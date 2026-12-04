// SPDX-License-Identifier: AGPL-3.0-or-later
//! The disposable dev account (index Global Constraints, "Accounts"), for local runs only. Its
//! file is named by `PAPERLINE_DEV_ACCOUNT_FILE`, is never committed, must be mode 0600, and is
//! JSON with exactly these keys:
//!
//! ```json
//! {"base_url": "https://<the server>/", "account": "<the disposable account>", "password": "<its password>"}
//! ```
//!
//! No account name is written anywhere in the repository. The refusal rule: the harness signs in
//! only as the account the file names, and [`DevAccount::check_account`] refuses every account id
//! other than that one; callers (B7) run it on the paired token's account id before their first
//! `/sync` request. Nothing here prints the URL, the account, the password or a token:
//! `DevAccount` has no `Debug`, and errors carry no text from the file.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use url::Url;

use super::TestkitError;

/// Environment variable naming the account file.
pub const DEV_ACCOUNT_ENV: &str = "PAPERLINE_DEV_ACCOUNT_FILE";

/// Largest account file accepted.
const MAX_FILE_BYTES: u64 = 4096;

/// The dev account read from its file.
pub struct DevAccount {
    base: Url,
    account: String,
    password: String,
    http: reqwest::Client,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountFile {
    base_url: String,
    account: String,
    password: String,
}

impl DevAccount {
    /// `Ok(None)` when `PAPERLINE_DEV_ACCOUNT_FILE` is unset (callers skip with a message).
    pub fn from_env() -> Result<Option<DevAccount>, TestkitError> {
        match std::env::var_os(DEV_ACCOUNT_ENV) {
            None => Ok(None),
            Some(path) => DevAccount::load(Path::new(&path)).map(Some),
        }
    }

    /// Reads and checks the account file.
    pub fn load(path: &Path) -> Result<DevAccount, TestkitError> {
        // One open: the mode and size checked are those of the file that is read, and the read itself
        // stops one byte past the limit, so a file that grows after the check is still refused.
        let file = std::fs::File::open(path)?;
        let meta = file.metadata()?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(TestkitError::Refused(
                "the dev account file must be mode 600",
            ));
        }
        if meta.len() > MAX_FILE_BYTES {
            return Err(TestkitError::Refused(
                "the dev account file is larger than 4 KiB",
            ));
        }
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(file, MAX_FILE_BYTES + 1),
            &mut bytes,
        )?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(TestkitError::Refused(
                "the dev account file is larger than 4 KiB",
            ));
        }
        let file: AccountFile = serde_json::from_slice(&bytes)
            .map_err(|_| TestkitError::Format("the dev account file is not the documented JSON"))?;
        if !(3..=32).contains(&file.account.len())
            || !file
                .account
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        {
            return Err(TestkitError::Refused(
                "the dev account file must name one plain account (3-32 lowercase letters or digits)",
            ));
        }
        let mut base = Url::parse(&file.base_url)
            .map_err(|_| TestkitError::Format("dev account base_url is not a URL"))?;
        if base.scheme() != "https"
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err(TestkitError::Refused(
                "dev account base_url must be a plain https URL",
            ));
        }
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| TestkitError::Network)?;
        Ok(DevAccount {
            base,
            account: file.account,
            password: file.password,
            http,
        })
    }

    /// The server's base URL (never print it).
    pub fn base(&self) -> &Url {
        &self.base
    }

    /// `Ok(())` only when `account_id` is the account the file names; every other account is refused.
    pub fn check_account(&self, account_id: &str) -> Result<(), TestkitError> {
        if account_id == self.account {
            Ok(())
        } else {
            Err(TestkitError::Refused(
                "the paired account is not the one the dev account file names",
            ))
        }
    }

    /// Signs in to the web UI as the file's account and mints a one-time code for it.
    pub async fn mint_code(&self) -> Result<String, TestkitError> {
        super::ui_mint_code(&self.http, &self.base, &self.account, &self.password).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::OpenOptionsExt;

    fn write(dir: &Path, mode: u32, text: &str) -> std::path::PathBuf {
        let path = dir.join("account.json");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(mode)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    /// A synthetic account name (never a real one).
    const GOOD: &str = r#"{"base_url":"https://rm.example.invalid/rm","account":"syntheticdev","password":"synthetic"}"#;

    #[test]
    fn loads_the_documented_file_and_normalises_the_base() {
        let dir = tempfile::tempdir().unwrap();
        let dev = DevAccount::load(&write(dir.path(), 0o600, GOOD)).unwrap();
        assert_eq!(dev.base().path(), "/rm/");
    }

    #[test]
    fn only_the_named_account_passes_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let dev = DevAccount::load(&write(dir.path(), 0o600, GOOD)).unwrap();
        dev.check_account("syntheticdev").unwrap();
        for other in ["someoneelse", "SyntheticDev", "syntheticdev ", ""] {
            assert!(
                matches!(dev.check_account(other), Err(TestkitError::Refused(_))),
                "{other:?}"
            );
        }
    }

    #[test]
    fn the_account_name_must_be_plain() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["", "ab", "has space", "UPPER", "dash-name"] {
            let text = GOOD.replace("syntheticdev", name);
            assert!(
                matches!(
                    DevAccount::load(&write(dir.path(), 0o600, &text)),
                    Err(TestkitError::Refused(_))
                ),
                "{name:?}"
            );
        }
    }

    #[test]
    fn refuses_a_file_others_can_read() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            DevAccount::load(&write(dir.path(), 0o644, GOOD)),
            Err(TestkitError::Refused(_))
        ));
    }

    #[test]
    fn refuses_plain_http_and_urls_with_credentials() {
        let dir = tempfile::tempdir().unwrap();
        for base in [
            "http://rm.example.invalid/",
            "https://u:p@rm.example.invalid/",
            "https://rm.example.invalid/?a=1",
        ] {
            let text = GOOD.replace("https://rm.example.invalid/rm", base);
            assert!(
                matches!(
                    DevAccount::load(&write(dir.path(), 0o600, &text)),
                    Err(TestkitError::Refused(_))
                ),
                "{base}"
            );
        }
    }

    #[test]
    fn accepts_exactly_4_kib_and_refuses_one_byte_more() {
        let dir = tempfile::tempdir().unwrap();
        let padded = |len: usize| format!("{GOOD}{}", " ".repeat(len - GOOD.len()));
        DevAccount::load(&write(dir.path(), 0o600, &padded(4096)))
            .expect("positive control: 4096 bytes load");
        assert!(matches!(
            DevAccount::load(&write(dir.path(), 0o600, &padded(4097))),
            Err(TestkitError::Refused(_))
        ));
    }

    #[test]
    fn refuses_unknown_keys_and_malformed_files() {
        let dir = tempfile::tempdir().unwrap();
        let extra = GOOD.replace("}", r#","token":"x"}"#);
        assert!(matches!(
            DevAccount::load(&write(dir.path(), 0o600, &extra)),
            Err(TestkitError::Format(_))
        ));
        assert!(matches!(
            DevAccount::load(&write(dir.path(), 0o600, "not json")),
            Err(TestkitError::Format(_))
        ));
    }
}
