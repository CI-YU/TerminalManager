//! 主機、資料夾、認證與主密碼的管理，以及 `sessions.json` 的讀寫。

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use zeroize::Zeroizing;

use crate::{
    crypto::Key,
    model::*,
    paths::{unix_time, write_atomic},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultState {
    /// 尚未設定主密碼。
    Unset,
    Locked,
    Unlocked,
}

pub struct Store {
    path: PathBuf,
    pub data: Data,
    /// 檔案無法讀取時的原因；此時停止寫入。
    pub read_error: Option<String>,
    key: Option<Key>,
    /// 解鎖後的密碼，或主密碼設定前輸入的密碼。
    passwords: HashMap<String, Zeroizing<String>>,
}

impl Store {
    pub fn load(dir: &Path) -> Self {
        let mut store = Self {
            path: dir.join("sessions.json"),
            data: Data::default(),
            read_error: None,
            key: None,
            passwords: HashMap::new(),
        };
        match store.read() {
            Ok(Some(data)) => store.data = data,
            Ok(None) => {},
            Err(e) => store.read_error = Some(format!("{e:#}")),
        }
        store
    }

    fn read(&self) -> Result<Option<Data>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("無法讀取 sessions.json"),
        };

        // 先只看版本：較新的格式不一定能以目前的結構解析。
        let value: serde_json::Result<serde_json::Value> = serde_json::from_slice(&bytes);
        if let Ok(value) = &value
            && value["version"].as_u64().is_some_and(|v| v > VERSION as u64)
        {
            bail!("sessions.json 由較新的版本寫入，本版本不會讀取或覆寫");
        }

        match value.and_then(serde_json::from_value::<Data>) {
            Ok(mut data) => {
                data.version = VERSION;
                Ok(Some(data))
            },
            Err(e) => {
                let backup = self.path.with_file_name(format!("sessions.json.bak-{}", unix_time()));
                match fs::copy(&self.path, &backup) {
                    Ok(_) => bail!("sessions.json 無法解析（{e}）。已備份為 {}", backup.display()),
                    Err(copy) => bail!("sessions.json 無法解析（{e}），備份也失敗：{copy}"),
                }
            },
        }
    }

    pub fn save(&self) -> Result<()> {
        if let Some(reason) = &self.read_error {
            bail!("資料檔讀取失敗，已停止寫入：{reason}");
        }
        write_atomic(&self.path, &serde_json::to_vec_pretty(&self.data)?)
    }

    /// 修改資料並存檔；存檔失敗時還原，讓畫面與檔案保持一致。
    fn commit<R>(&mut self, change: impl FnOnce(&mut Data) -> Result<R>) -> Result<R> {
        let before = self.data.clone();
        let result = change(&mut self.data).and_then(|r| self.save().map(|_| r));
        if result.is_err() {
            self.data = before;
        }
        result
    }

    // ---- 主機 ----

    pub fn save_host(&mut self, original: Option<&str>, mut host: Host) -> Result<()> {
        host.name = host.name.trim().to_owned();
        host.host = host.host.trim().to_owned();
        host.folder = normalize_folder(&host.folder);
        if host.name.is_empty() {
            bail!("名稱不可空白");
        }
        if Some(host.name.as_str()) != original && self.data.host(&host.name).is_some() {
            bail!("已有同名的主機「{}」", host.name);
        }
        if host.kind == HostKind::Ssh {
            if host.host.is_empty() {
                bail!("主機不可空白");
            }
            if host.port == 0 {
                bail!("埠必須為 1–65535");
            }
            match &host.credential {
                None => bail!("請選擇認證"),
                Some(c) if self.data.credential(c).is_none() => bail!("認證「{c}」不存在"),
                _ => {},
            }
            validate_forwards(&host.forwards).map_err(anyhow::Error::msg)?;
        }

        self.commit(|data| {
            let name = host.name.clone();
            add_folder(&mut data.folders, &host.folder);
            match original.and_then(|o| data.hosts.iter().position(|h| h.name == o)) {
                Some(i) => data.hosts[i] = host,
                None => data.hosts.push(host),
            }
            if let Some(original) = original.filter(|o| *o != name) {
                for h in &mut data.hosts {
                    if h.jump.as_deref() == Some(original) {
                        h.jump = Some(name.clone());
                    }
                }
            }
            if data.host(&name).is_some_and(|h| h.kind == HostKind::Ssh) {
                data.jump_chain(&name).map_err(anyhow::Error::msg)?;
            }
            Ok(())
        })
    }

    pub fn delete_host(&mut self, name: &str) -> Result<()> {
        self.commit(|data| {
            data.hosts.retain(|h| h.name != name);
            Ok(())
        })
    }

    pub fn move_host(&mut self, name: &str, folder: &str) -> Result<()> {
        self.commit(|data| {
            if let Some(h) = data.hosts.iter_mut().find(|h| h.name == name) {
                h.folder = folder.to_owned();
            }
            Ok(())
        })
    }

    // ---- 資料夾 ----

    pub fn create_folder(&mut self, path: &str) -> Result<()> {
        let path = normalize_folder(path);
        if path.is_empty() {
            bail!("資料夾名稱不可空白");
        }
        if self.folders().contains(&path) {
            bail!("資料夾「{path}」已存在");
        }
        self.commit(|data| {
            add_folder(&mut data.folders, &path);
            Ok(())
        })
    }

    /// 刪除資料夾：主機移到上一層，子資料夾保留相對路徑。
    pub fn delete_folder(&mut self, path: &str) -> Result<()> {
        let parent = path.rsplit_once('/').map_or("", |(p, _)| p).to_owned();
        let moved = |folder: &str| -> Option<String> {
            let rest = folder.strip_prefix(path)?;
            if rest.is_empty() {
                return Some(parent.clone());
            }
            let rest = rest.strip_prefix('/')?;
            Some(if parent.is_empty() { rest.to_owned() } else { format!("{parent}/{rest}") })
        };
        self.commit(|data| {
            for h in &mut data.hosts {
                if let Some(new) = moved(&h.folder) {
                    h.folder = new;
                }
            }
            let old = std::mem::take(&mut data.folders);
            for f in old {
                add_folder(&mut data.folders, &moved(&f).unwrap_or(f));
            }
            Ok(())
        })
    }

    /// 所有資料夾，含只出現在主機上的路徑與中間層，依名稱排序。
    pub fn folders(&self) -> Vec<String> {
        let mut all = Vec::new();
        let paths = self.data.folders.iter().chain(self.data.hosts.iter().map(|h| &h.folder));
        for path in paths {
            add_folder(&mut all, path);
        }
        all.sort_by_key(|p| p.split('/').map(str::to_lowercase).collect::<Vec<_>>());
        all
    }

    // ---- 認證 ----

    pub fn vault_state(&self) -> VaultState {
        match (&self.data.vault, &self.key) {
            (None, _) => VaultState::Unset,
            (Some(_), None) => VaultState::Locked,
            (Some(_), Some(_)) => VaultState::Unlocked,
        }
    }

    /// 有密碼只存在記憶體中，等待設定主密碼。
    pub fn needs_master_password(&self) -> bool {
        self.data.vault.is_none() && !self.passwords.is_empty()
    }

    /// 新增或編輯認證。`password` 留空表示沿用原密碼。
    pub fn save_credential(
        &mut self,
        original: Option<&str>,
        name: &str,
        user: &str,
        password: &str,
    ) -> Result<()> {
        let (name, user) = (name.trim().to_owned(), user.trim().to_owned());
        if self.vault_state() == VaultState::Locked {
            bail!("請先輸入主密碼解鎖");
        }
        if name.is_empty() {
            bail!("名稱不可空白");
        }
        if user.is_empty() {
            bail!("使用者不可空白");
        }
        if Some(name.as_str()) != original && self.data.credential(&name).is_some() {
            bail!("已有同名的認證「{name}」");
        }

        let sealed = match &self.key {
            Some(key) if !password.is_empty() => Some(key.seal(password.as_bytes())?),
            _ => None,
        };
        self.commit(|data| {
            let index = original.and_then(|o| data.credentials.iter().position(|c| c.name == o));
            let credential = match index {
                Some(i) => &mut data.credentials[i],
                None => {
                    data.credentials.push(Credential::default());
                    data.credentials.last_mut().expect("剛加入")
                },
            };
            credential.name = name.clone();
            credential.user = user;
            if sealed.is_some() {
                credential.password = sealed;
            }
            if let Some(original) = original {
                for h in &mut data.hosts {
                    if h.credential.as_deref() == Some(original) {
                        h.credential = Some(name.clone());
                    }
                }
            }
            Ok(())
        })?;

        let old = original.and_then(|o| self.passwords.remove(o));
        if !password.is_empty() {
            self.passwords.insert(name, Zeroizing::new(password.to_owned()));
        } else if let Some(old) = old {
            self.passwords.insert(name, old);
        }
        Ok(())
    }

    pub fn credential_usage(&self, name: &str) -> usize {
        self.data.hosts.iter().filter(|h| h.credential.as_deref() == Some(name)).count()
    }

    pub fn delete_credential(&mut self, name: &str) -> Result<()> {
        self.commit(|data| {
            data.credentials.retain(|c| c.name != name);
            for h in &mut data.hosts {
                if h.credential.as_deref() == Some(name) {
                    h.credential = None;
                }
            }
            Ok(())
        })?;
        self.passwords.remove(name);
        Ok(())
    }

    pub fn password(&self, credential: &str) -> Option<&Zeroizing<String>> {
        self.passwords.get(credential)
    }

    // ---- 主密碼 ----

    /// 以新金鑰加密目前記憶體中的所有密碼。
    fn rekey(&mut self, master: &str) -> Result<()> {
        let (key, header) = Key::create(master)?;
        let sealed = self
            .passwords
            .iter()
            .map(|(name, p)| Ok((name.clone(), key.seal(p.as_bytes())?)))
            .collect::<Result<HashMap<_, _>>>()?;
        self.commit(|data| {
            data.vault = Some(header);
            for c in &mut data.credentials {
                c.password = sealed.get(&c.name).cloned();
            }
            Ok(())
        })?;
        self.key = Some(key);
        Ok(())
    }

    pub fn set_master(&mut self, master: &str, again: &str) -> Result<()> {
        if self.data.vault.is_some() {
            bail!("已設定過主密碼");
        }
        check_new_master(master, again)?;
        self.rekey(master)
    }

    pub fn change_master(&mut self, current: &str, master: &str, again: &str) -> Result<()> {
        check_new_master(master, again)?;
        if !self.unlock(current)? {
            bail!("目前的主密碼不正確");
        }
        self.rekey(master)
    }

    /// 回傳主密碼是否正確。
    pub fn unlock(&mut self, master: &str) -> Result<bool> {
        let Some(header) = &self.data.vault else { bail!("尚未設定主密碼") };
        let Some(key) = Key::unlock(master, header)? else { return Ok(false) };
        let mut passwords = HashMap::new();
        for c in &self.data.credentials {
            let Some(sealed) = &c.password else { continue };
            let plain = key.open(sealed).with_context(|| format!("認證「{}」", c.name))?;
            let text = std::str::from_utf8(&plain)
                .with_context(|| format!("認證「{}」的密碼不是文字", c.name))?;
            passwords.insert(c.name.clone(), Zeroizing::new(text.to_owned()));
        }
        self.passwords = passwords;
        self.key = Some(key);
        Ok(true)
    }

    // ---- 連線 ----

    /// 解析目標與跳板，並帶入帳號密碼與已記住的指紋。
    pub fn resolve(&self, name: &str) -> Result<Vec<Hop>, String> {
        self.data
            .jump_chain(name)?
            .into_iter()
            .map(|h| {
                let credential = h
                    .credential
                    .as_deref()
                    .and_then(|c| self.data.credential(c))
                    .ok_or_else(|| format!("主機「{}」沒有設定認證", h.name))?;
                let password = self
                    .password(&credential.name)
                    .cloned()
                    .ok_or_else(|| format!("認證「{}」沒有保存密碼", credential.name))?;
                Ok(Hop {
                    name: h.name.clone(),
                    host: h.host.clone(),
                    port: h.port,
                    user: credential.user.clone(),
                    password,
                    fingerprint: self
                        .data
                        .known_hosts
                        .get(&known_host_key(&h.host, h.port))
                        .cloned(),
                })
            })
            .collect()
    }

    pub fn remember_fingerprint(&mut self, address: &str, fingerprint: &str) -> Result<()> {
        self.commit(|data| {
            // 已有紀錄時不覆寫：指紋不符必須由使用者自行處理。
            data.known_hosts.entry(address.to_owned()).or_insert_with(|| fingerprint.to_owned());
            Ok(())
        })
    }

    /// 可帶入終端機的認證：該主機自己的排最前，沒有密碼的不列出。
    pub fn fill_candidates(&self, host: Option<&str>) -> Vec<(String, String)> {
        let own = host.and_then(|h| self.data.host(h)).and_then(|h| h.credential.as_deref());
        let mut list: Vec<_> =
            self.data.credentials.iter().filter(|c| self.password(&c.name).is_some()).collect();
        list.sort_by_key(|c| Some(c.name.as_str()) != own);
        list.into_iter().map(|c| (c.name.clone(), c.user.clone())).collect()
    }

    /// 符合搜尋文字的主機。
    pub fn search(&self, query: &str) -> Vec<&Host> {
        let query = query.trim().to_lowercase();
        let hit = |text: &str| text.to_lowercase().contains(&query);
        self.data
            .hosts
            .iter()
            .filter(|h| {
                let user = h.credential.as_deref().and_then(|c| self.data.credential(c));
                hit(&h.name)
                    || hit(&h.host)
                    || hit(&h.folder)
                    || h.credential.as_deref().is_some_and(hit)
                    || user.is_some_and(|c| hit(&c.user))
            })
            .collect()
    }
}

fn check_new_master(master: &str, again: &str) -> Result<()> {
    if master.trim().is_empty() {
        bail!("主密碼不可空白");
    }
    if master != again {
        bail!("兩次輸入的主密碼不一致");
    }
    Ok(())
}

/// 加入資料夾與其所有上層。
fn add_folder(folders: &mut Vec<String>, path: &str) {
    let mut current = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        if !current.is_empty() {
            current.push('/');
        }
        current.push_str(part);
        if !folders.contains(&current) {
            folders.push(current.clone());
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub struct TempDir(pub PathBuf);
    impl TempDir {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("tm-test-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn host(name: &str) -> Host {
        Host {
            name: name.into(),
            host: "10.0.0.1".into(),
            port: 22,
            credential: Some("root".into()),
            ..Default::default()
        }
    }

    fn store(dir: &TempDir) -> Store {
        let mut s = Store::load(&dir.0);
        s.save_credential(None, "root", "root", "s3cret").unwrap();
        s
    }

    fn file(dir: &TempDir) -> String {
        fs::read_to_string(dir.0.join("sessions.json")).unwrap()
    }

    #[test]
    fn password_is_not_written_before_master_is_set() {
        let dir = TempDir::new();
        let mut s = store(&dir);
        assert!(s.needs_master_password());
        assert!(!file(&dir).contains("password") && !file(&dir).contains("s3cret"));
        assert!(s.set_master("m", "x").is_err());
        assert!(s.set_master(" ", " ").is_err());
        s.set_master("m", "m").unwrap();
        assert!(file(&dir).contains("ciphertext") && !file(&dir).contains("s3cret"));
        assert!(!s.needs_master_password());
    }

    #[test]
    fn locked_store_refuses_credentials_until_unlocked() {
        let dir = TempDir::new();
        store(&dir).set_master("m", "m").unwrap();
        let mut s = Store::load(&dir.0);
        assert_eq!(s.vault_state(), VaultState::Locked);
        assert!(s.save_credential(None, "b", "b", "b").is_err());
        assert!(!s.unlock("wrong").unwrap());
        assert!(s.unlock("m").unwrap());
        assert_eq!(s.password("root").unwrap().as_str(), "s3cret");
    }

    #[test]
    fn changing_master_reencrypts_everything() {
        let dir = TempDir::new();
        let mut s = store(&dir);
        s.set_master("old", "old").unwrap();
        let before = s.data.credentials[0].password.clone();
        assert!(s.change_master("bad", "new", "new").is_err());
        s.change_master("old", "new", "new").unwrap();
        assert_ne!(s.data.credentials[0].password, before);
        let mut s = Store::load(&dir.0);
        assert!(!s.unlock("old").unwrap());
        assert!(s.unlock("new").unwrap());
        assert_eq!(s.password("root").unwrap().as_str(), "s3cret");
    }

    #[test]
    fn blank_password_keeps_the_old_one_and_rename_updates_hosts() {
        let dir = TempDir::new();
        let mut s = store(&dir);
        s.set_master("m", "m").unwrap();
        s.save_host(None, host("h")).unwrap();
        s.save_credential(Some("root"), "admin", "admin", "").unwrap();
        assert_eq!(s.password("admin").unwrap().as_str(), "s3cret");
        assert_eq!(s.data.hosts[0].credential.as_deref(), Some("admin"));
        assert_eq!(s.credential_usage("admin"), 1);
        let mut s = Store::load(&dir.0);
        s.unlock("m").unwrap();
        assert_eq!(s.password("admin").unwrap().as_str(), "s3cret");
    }

    #[test]
    fn host_rules() {
        let dir = TempDir::new();
        let mut s = store(&dir);
        s.save_host(None, host("a")).unwrap();
        assert!(s.save_host(None, host("a")).is_err());
        assert!(s.save_host(None, host(" ")).is_err());
        assert!(s.save_host(None, Host { port: 0, ..host("b") }).is_err());
        assert!(s.save_host(None, Host { host: "".into(), ..host("b") }).is_err());
        assert!(s.save_host(None, Host { credential: None, ..host("b") }).is_err());
        assert!(s.save_host(None, Host { jump: Some("b".into()), ..host("b") }).is_err());
        assert_eq!(s.data.hosts.len(), 1);
    }

    #[test]
    fn renaming_a_host_updates_jumps() {
        let dir = TempDir::new();
        let mut s = store(&dir);
        s.save_host(None, host("jump")).unwrap();
        s.save_host(None, Host { jump: Some("jump".into()), ..host("t") }).unwrap();
        s.save_host(Some("jump"), host("gate")).unwrap();
        assert_eq!(s.data.host("t").unwrap().jump.as_deref(), Some("gate"));
        assert_eq!(s.resolve("t").unwrap().len(), 2);
    }

    #[test]
    fn deleting_a_folder_keeps_relative_paths() {
        let dir = TempDir::new();
        let mut s = store(&dir);
        for (name, folder) in [("x", "a/b"), ("y", "a/b/c"), ("z", "a/bb")] {
            s.save_host(None, Host { folder: folder.into(), ..host(name) }).unwrap();
        }
        s.create_folder("a/b/empty").unwrap();
        s.delete_folder("a/b").unwrap();
        let folder = |n: &str| s.data.host(n).unwrap().folder.clone();
        assert_eq!((folder("x"), folder("y"), folder("z")), ("a".into(), "a/c".into(), "a/bb".into()));
        assert_eq!(s.folders(), ["a", "a/bb", "a/c", "a/empty"]);
    }

    #[test]
    fn broken_file_is_backed_up_and_never_overwritten() {
        let dir = TempDir::new();
        fs::write(dir.0.join("sessions.json"), "{oops").unwrap();
        let mut s = Store::load(&dir.0);
        assert!(s.read_error.is_some());
        assert!(s.create_folder("x").is_err());
        assert_eq!(file(&dir), "{oops");
        let backups = fs::read_dir(&dir.0)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains(".bak-"))
            .count();
        assert_eq!(backups, 1);
    }

    #[test]
    fn newer_file_is_neither_read_nor_backed_up() {
        let dir = TempDir::new();
        let text = r#"{"version":99,"hosts":"different"}"#;
        fs::write(dir.0.join("sessions.json"), text).unwrap();
        let mut s = Store::load(&dir.0);
        assert!(s.read_error.as_ref().unwrap().contains("較新"));
        assert!(s.create_folder("x").is_err());
        assert_eq!(file(&dir), text);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn known_fingerprint_is_not_replaced() {
        let dir = TempDir::new();
        let mut s = store(&dir);
        s.save_host(None, host("h")).unwrap();
        s.remember_fingerprint("10.0.0.1:22", "SHA256:a").unwrap();
        s.remember_fingerprint("10.0.0.1:22", "SHA256:b").unwrap();
        assert_eq!(s.resolve("h").unwrap()[0].fingerprint.as_deref(), Some("SHA256:a"));
    }

    #[test]
    fn search_and_fill_order() {
        let dir = TempDir::new();
        let mut s = store(&dir);
        s.save_credential(None, "db", "postgres", "x").unwrap();
        s.save_credential(None, "empty", "nobody", "").unwrap();
        s.save_host(None, Host { credential: Some("db".into()), ..host("Prod") }).unwrap();
        for q in ["prod", "10.0", "DB", "postg"] {
            assert_eq!(s.search(q).len(), 1, "{q}");
        }
        assert!(s.search("zzz").is_empty());
        let names: Vec<_> = s.fill_candidates(Some("Prod")).into_iter().map(|c| c.0).collect();
        assert_eq!(names, ["db", "root"]);
    }
}
