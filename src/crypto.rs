//! 主密碼與認證密碼的加密。
//!
//! Argon2id 由主密碼衍生 32 位元組金鑰，每個密碼以 XChaCha20-Poly1305 與獨立 nonce 加密。

use anyhow::{Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce, aead::Aead};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const CHECK_TEXT: &[u8] = b"terminal-manager-vault-v1";
const MEMORY_KIB: u32 = 19 * 1024;
const ITERATIONS: u32 = 2;
const PARALLELISM: u32 = 1;

/// 一段密文，欄位皆為 base64。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    pub nonce: String,
    pub ciphertext: String,
}

/// 保存在檔案中的主密碼資訊：鹽，以及用來驗證主密碼的密文。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultHeader {
    pub salt: String,
    pub check: Sealed,
}

pub struct Key(Zeroizing<[u8; 32]>);

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("無法取得系統亂數：{e}"))?;
    Ok(bytes)
}

fn derive(password: &str, salt: &[u8]) -> Result<Key> {
    let params = Params::new(MEMORY_KIB, ITERATIONS, PARALLELISM, Some(32))
        .map_err(|e| anyhow!("Argon2 參數錯誤：{e}"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, key.as_mut())
        .map_err(|e| anyhow!("無法衍生金鑰：{e}"))?;
    Ok(Key(key))
}

impl Key {
    /// 以新的主密碼建立金鑰，並產生要寫入檔案的資訊。
    pub fn create(password: &str) -> Result<(Key, VaultHeader)> {
        if password.trim().is_empty() {
            bail!("主密碼不可空白");
        }
        let salt = random::<16>()?;
        let key = derive(password, &salt)?;
        let check = key.seal(CHECK_TEXT)?;
        Ok((key, VaultHeader { salt: STANDARD.encode(salt), check }))
    }

    /// 以輸入的主密碼解鎖；密碼錯誤時回傳 `None`。
    pub fn unlock(password: &str, header: &VaultHeader) -> Result<Option<Key>> {
        let salt = STANDARD.decode(&header.salt).map_err(|_| anyhow!("主密碼資料損壞"))?;
        let key = derive(password, &salt)?;
        Ok(match key.open(&header.check) {
            Ok(text) if text.as_slice() == CHECK_TEXT => Some(key),
            _ => None,
        })
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new((&*self.0).into())
    }

    pub fn seal(&self, plain: &[u8]) -> Result<Sealed> {
        let nonce = random::<24>()?;
        let ciphertext = self
            .cipher()
            .encrypt(&XNonce::from(nonce), plain)
            .map_err(|_| anyhow!("加密失敗"))?;
        Ok(Sealed { nonce: STANDARD.encode(nonce), ciphertext: STANDARD.encode(ciphertext) })
    }

    pub fn open(&self, sealed: &Sealed) -> Result<Zeroizing<Vec<u8>>> {
        let nonce: [u8; 24] = STANDARD
            .decode(&sealed.nonce)
            .ok()
            .and_then(|n| n.try_into().ok())
            .ok_or_else(|| anyhow!("密文格式錯誤"))?;
        let ciphertext =
            STANDARD.decode(&sealed.ciphertext).map_err(|_| anyhow!("密文格式錯誤"))?;
        self.cipher()
            .decrypt(&XNonce::from(nonce), ciphertext.as_slice())
            .map(Zeroizing::new)
            .map_err(|_| anyhow!("解密失敗"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlock_accepts_only_the_right_password() {
        let (key, header) = Key::create("正確的主密碼").unwrap();
        let sealed = key.seal("p@ss 密碼".as_bytes()).unwrap();
        assert!(Key::unlock("錯的", &header).unwrap().is_none());
        let again = Key::unlock("正確的主密碼", &header).unwrap().unwrap();
        assert_eq!(again.open(&sealed).unwrap().as_slice(), "p@ss 密碼".as_bytes());
    }

    #[test]
    fn same_text_gets_a_new_nonce_each_time() {
        let (key, _) = Key::create("k").unwrap();
        let (a, b) = (key.seal(b"x").unwrap(), key.seal(b"x").unwrap());
        assert_ne!(a.nonce, b.nonce);
        assert_ne!(a.ciphertext, b.ciphertext);
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let (key, _) = Key::create("k").unwrap();
        let mut sealed = key.seal(b"secret").unwrap();
        let mut raw = STANDARD.decode(&sealed.ciphertext).unwrap();
        raw[0] ^= 1;
        sealed.ciphertext = STANDARD.encode(raw);
        assert!(key.open(&sealed).is_err());
    }

    #[test]
    fn blank_master_password_is_rejected() {
        assert!(Key::create("  ").is_err());
    }
}
