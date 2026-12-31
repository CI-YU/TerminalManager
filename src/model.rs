//! `sessions.json` 的資料結構與連線解析。未知欄位一律原樣保留。

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zeroize::Zeroizing;

use crate::crypto::{Sealed, VaultHeader};

pub const VERSION: u32 = 1;
/// 目標主機加跳板的上限。
pub const MAX_CHAIN: usize = 8;

type Extra = Map<String, Value>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostKind {
    #[default]
    Ssh,
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LabelColor {
    Red,
    Orange,
    Yellow,
    Green,
    Cyan,
    Blue,
    Purple,
}

impl LabelColor {
    pub const ALL: [Self; 7] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Cyan,
        Self::Blue,
        Self::Purple,
    ];

    pub fn rgb(self) -> u32 {
        match self {
            Self::Red => 0xe5534b,
            Self::Orange => 0xe0823d,
            Self::Yellow => 0xd4a72c,
            Self::Green => 0x57ab5a,
            Self::Cyan => 0x39a5b0,
            Self::Blue => 0x4d8fea,
            Self::Purple => 0xa371f7,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Red => "紅",
            Self::Orange => "橙",
            Self::Yellow => "黃",
            Self::Green => "綠",
            Self::Cyan => "青",
            Self::Blue => "藍",
            Self::Purple => "紫",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForwardKind {
    #[default]
    Local,
    Remote,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forward {
    pub kind: ForwardKind,
    #[serde(default)]
    pub bind: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub target_port: u16,
}

impl Forward {
    pub fn bind_address(&self) -> &str {
        match self.bind.trim() {
            "" => "127.0.0.1",
            bind => bind,
        }
    }

    /// 監聽位址是否會讓其他電腦連入。
    pub fn is_public(&self) -> bool {
        let bind = self.bind_address().trim_matches(['[', ']']);
        bind != "localhost"
            && !bind.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }
}

impl fmt::Display for Forward {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let flag = if self.kind == ForwardKind::Local { "-L" } else { "-R" };
        write!(
            f,
            "{flag} {}:{} → {}:{}",
            self.bind_address(),
            self.port,
            self.target.trim(),
            self.target_port
        )
    }
}

pub fn validate_forwards(forwards: &[Forward]) -> Result<(), String> {
    for (i, fw) in forwards.iter().enumerate() {
        let n = i + 1;
        if fw.kind == ForwardKind::Local && fw.port == 0 {
            return Err(format!("第 {n} 筆埠轉發：監聽埠必須為 1–65535"));
        }
        if fw.target_port == 0 {
            return Err(format!("第 {n} 筆埠轉發：目標埠必須為 1–65535"));
        }
        if fw.target.trim().is_empty() {
            return Err(format!("第 {n} 筆埠轉發：目標主機不可空白"));
        }
        let same = |o: &&Forward| {
            o.kind == fw.kind
                && o.port == fw.port
                && o.bind_address().eq_ignore_ascii_case(fw.bind_address())
        };
        if fw.port != 0 && forwards[..i].iter().any(|o| same(&o)) {
            return Err(format!("第 {n} 筆埠轉發：重複監聽 {}:{}", fw.bind_address(), fw.port));
        }
    }
    Ok(())
}

fn default_port() -> u16 {
    22
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Host {
    pub name: String,
    #[serde(default)]
    pub kind: HostKind,
    #[serde(default)]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<Forward>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// 以 `/` 分隔的資料夾路徑，空字串為根目錄。
    #[serde(default)]
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<LabelColor>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Credential {
    pub name: String,
    #[serde(default)]
    pub user: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Sealed>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Data {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub hosts: Vec<Host>,
    #[serde(default)]
    pub credentials: Vec<Credential>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<VaultHeader>,
    /// `位址:埠` → `SHA256:...`
    #[serde(default)]
    pub known_hosts: std::collections::BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Data {
    fn default() -> Self {
        Self {
            version: VERSION,
            folders: Vec::new(),
            hosts: Vec::new(),
            credentials: Vec::new(),
            vault: None,
            known_hosts: Default::default(),
            extra: Map::new(),
        }
    }
}

/// 連線途中的一台主機，含登入所需的資料。
#[derive(Clone)]
pub struct Hop {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Zeroizing<String>,
    pub fingerprint: Option<String>,
}

impl Hop {
    pub fn address(&self) -> String {
        known_host_key(&self.host, self.port)
    }
}

pub fn known_host_key(host: &str, port: u16) -> String {
    format!("{}:{port}", host.trim().to_ascii_lowercase())
}

impl fmt::Debug for Hop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hop")
            .field("name", &self.name)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &"<已遮蔽>")
            .field("fingerprint", &self.fingerprint)
            .finish()
    }
}

impl Data {
    pub fn host(&self, name: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.name == name)
    }

    pub fn credential(&self, name: &str) -> Option<&Credential> {
        self.credentials.iter().find(|c| c.name == name)
    }

    /// 由最外層跳板到目標主機的順序。
    pub fn jump_chain(&self, name: &str) -> Result<Vec<&Host>, String> {
        let mut chain: Vec<&Host> = Vec::new();
        let mut next = Some(name);
        while let Some(name) = next {
            let is_target = chain.is_empty();
            let Some(host) = self.host(name) else {
                return Err(if is_target {
                    format!("找不到主機「{name}」")
                } else {
                    format!("跳板「{name}」不存在")
                });
            };
            if host.kind != HostKind::Ssh {
                return Err(format!("跳板「{name}」不是 SSH 主機"));
            }
            if chain.iter().any(|h| h.name == host.name) {
                return Err(format!("跳板設定成循環：「{name}」重複出現"));
            }
            chain.push(host);
            if chain.len() > MAX_CHAIN {
                return Err(format!("跳板過多：目標加跳板最多 {MAX_CHAIN} 台"));
            }
            next = host.jump.as_deref().filter(|j| !j.is_empty());
        }
        chain.reverse();
        Ok(chain)
    }
}

/// 整理使用者輸入的資料夾路徑。
pub fn normalize_folder(path: &str) -> String {
    path.split('/').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn ssh(name: &str, jump: Option<&str>) -> Host {
        Host {
            name: name.into(),
            host: format!("{name}.example"),
            port: 22,
            jump: jump.map(Into::into),
            ..Default::default()
        }
    }

    fn data(hosts: Vec<Host>) -> Data {
        Data { hosts, ..Default::default() }
    }

    #[test]
    fn jump_chain_runs_from_outermost_to_target() {
        let d = data(vec![ssh("t", Some("b")), ssh("b", Some("a")), ssh("a", None)]);
        let names: Vec<_> = d.jump_chain("t").unwrap().iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "t"]);
    }

    #[test]
    fn jump_chain_errors_are_specific() {
        let d = data(vec![ssh("a", Some("b")), ssh("b", Some("a")), ssh("c", Some("gone"))]);
        assert!(d.jump_chain("a").unwrap_err().contains("循環"));
        assert!(d.jump_chain("c").unwrap_err().contains("不存在"));
        let mut local = ssh("l", None);
        local.kind = HostKind::Local;
        let d = data(vec![ssh("t", Some("l")), local]);
        assert!(d.jump_chain("t").unwrap_err().contains("不是 SSH"));
    }

    #[test]
    fn jump_chain_allows_eight_hosts() {
        let make = |n: usize| {
            data(
                (0..n)
                    .map(|i| ssh(&i.to_string(), (i + 1 < n).then(|| (i + 1).to_string()).as_deref()))
                    .collect(),
            )
        };
        assert_eq!(make(8).jump_chain("0").unwrap().len(), 8);
        assert!(make(9).jump_chain("0").unwrap_err().contains("最多 8 台"));
    }

    #[test]
    fn forwards_are_validated() {
        let ok = Forward {
            kind: ForwardKind::Local,
            port: 8080,
            target: "db".into(),
            target_port: 5432,
            ..Default::default()
        };
        let check = |f: Vec<Forward>| validate_forwards(&f);
        assert!(check(vec![ok.clone()]).is_ok());
        assert!(check(vec![Forward { port: 0, ..ok.clone() }]).is_err());
        assert!(check(vec![Forward { target_port: 0, ..ok.clone() }]).is_err());
        assert!(check(vec![Forward { target: " ".into(), ..ok.clone() }]).is_err());
        let explicit = Forward { bind: "127.0.0.1".into(), ..ok.clone() };
        assert!(check(vec![ok.clone(), explicit]).unwrap_err().contains("重複"));
        let remote = Forward { kind: ForwardKind::Remote, ..ok.clone() };
        assert!(check(vec![ok.clone(), remote]).is_ok());
    }

    #[test]
    fn public_binds_are_detected() {
        let bind = |b: &str| Forward { bind: b.into(), ..Default::default() }.is_public();
        assert!(!bind(""));
        assert!(!bind("localhost"));
        assert!(!bind("127.0.0.1"));
        assert!(!bind("::1"));
        assert!(bind("0.0.0.0"));
        assert!(bind("::"));
        assert!(bind("192.168.1.5"));
    }

    #[test]
    fn debug_output_hides_the_password() {
        let hop = Hop {
            name: "n".into(),
            host: "h".into(),
            port: 22,
            user: "u".into(),
            password: Zeroizing::new("hunter2".into()),
            fingerprint: None,
        };
        assert!(!format!("{hop:?}").contains("hunter2"));
    }

    #[test]
    fn unknown_fields_survive_a_round_trip() {
        let text = r#"{"version":1,"hosts":[{"name":"w","kind":"ssh","host":"x","port":22,
            "folder":"","resolution":"1920x1080"}],"future":{"a":1}}"#;
        let d: Data = serde_json::from_str(text).unwrap();
        let back: Value = serde_json::to_value(&d).unwrap();
        assert_eq!(back["hosts"][0]["resolution"], "1920x1080");
        assert_eq!(back["future"]["a"], 1);
    }

    #[test]
    fn folder_paths_are_normalized() {
        assert_eq!(normalize_folder(" /a// b /"), "a/b");
        assert_eq!(normalize_folder(""), "");
    }
}
