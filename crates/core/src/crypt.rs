//! Encrypted backup files ([ADR 0052]): the [age] format (`age-encryption.org/v1`) with a
//! passphrase. A file is an ordinary age file, so any age tool opens it with the passphrase,
//! without PuriCat: `age --decrypt -o shop.sql.gz shop.sql.gz.age`.
//!
//! Only this module knows how a file is encrypted. A passphrase is the one way today; a key
//! file instead would change [`writer`] and [`reader`] and nothing that calls them.
//!
//! [ADR 0052]: ../../../docs/adr/0052-encrypted-backups.md
//! [age]: https://age-encryption.org/v1

use std::io::{self, Read, Write};
use std::path::Path;

use age::secrecy::SecretString;
use age::stream::{StreamReader, StreamWriter};
use age::DecryptError;

use crate::{Error, Result};

/// What an encrypted backup's name ends with, after the plain file's own ending.
pub const SUFFIX: &str = ".age";

/// The fewest characters a new passphrase may have.
pub const MIN_PASSPHRASE: usize = 12;

/// Whether a backup file is encrypted, read from the name PuriCat gave it.
pub fn is_encrypted(file: &Path) -> bool {
    file.file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase().ends_with(SUFFIX))
        .unwrap_or(false)
}

/// Whether `passphrase` may be saved for the backups made from now on. It must be long, and
/// typeable at the prompt of an age tool: one line, no space at either end.
pub fn check_new_passphrase(passphrase: &str) -> Result<()> {
    if passphrase.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "A passphrase is one line, without tabs or other control characters.".into(),
        ));
    }
    if passphrase.trim() != passphrase {
        return Err(Error::Invalid(
            "A passphrase does not start or end with a space.".into(),
        ));
    }
    if passphrase.chars().count() < MIN_PASSPHRASE {
        return Err(Error::Invalid(format!(
            "A passphrase has at least {MIN_PASSPHRASE} characters."
        )));
    }
    Ok(())
}

/// Encrypt everything written into `output` with `passphrase`. The end of the file is
/// written by [`StreamWriter::finish`], which must be called: a file without it does not open.
pub fn writer<W: Write>(output: W, passphrase: &str) -> io::Result<StreamWriter<W>> {
    age::Encryptor::with_user_passphrase(SecretString::from(passphrase.to_owned()))
        .wrap_output(output)
}

/// Read `input`, an encrypted file, as it was before it was encrypted. The passphrase is
/// checked here, from the file's header; the rest is checked as it is read, and a part that
/// was changed or cut off is a read error.
pub fn reader<R: Read>(input: R, passphrase: &str) -> Result<StreamReader<R>> {
    let decryptor = age::Decryptor::new(input).map_err(refused)?;
    if !decryptor.is_scrypt() {
        return Err(Error::Invalid(
            "This file is encrypted to a key, not with a passphrase: PuriCat does not open it."
                .into(),
        ));
    }
    let identity = age::scrypt::Identity::new(SecretString::from(passphrase.to_owned()));
    decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(refused)
}

/// Whether `passphrase` opens `file`. Only the header is read: about a second of work.
pub fn check(file: &Path, passphrase: &str) -> Result<()> {
    let source = std::fs::File::open(file).map_err(|e| {
        Error::Invalid(format!(
            "The backup file {} cannot be read: {e}",
            file.display()
        ))
    })?;
    reader(source, passphrase).map(|_| ())
}

fn refused(e: DecryptError) -> Error {
    match e {
        DecryptError::DecryptionFailed
        | DecryptError::NoMatchingKeys
        | DecryptError::KeyDecryptionFailed => {
            Error::Passphrase("This passphrase does not open the backup.".into())
        }
        DecryptError::InvalidMac => Error::Invalid(
            "The header of the backup file was changed or damaged: it cannot be opened.".into(),
        ),
        DecryptError::ExcessiveWork { .. } => Error::Unsupported(
            "This backup was encrypted with more work per passphrase than this computer allows: it was made on a much faster one. Open it there, or with an age tool."
                .into(),
        ),
        DecryptError::Io(e) => Error::Io(e),
        _ => Error::Invalid(
            "This is not an encrypted backup PuriCat can open (age-encryption.org/v1).".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(plain: &[u8], passphrase: &str) -> Vec<u8> {
        let mut out = writer(Vec::new(), passphrase).unwrap();
        out.write_all(plain).unwrap();
        out.finish().unwrap()
    }

    fn opened(file: &[u8], passphrase: &str) -> Result<Vec<u8>> {
        let mut plain = Vec::new();
        reader(file, passphrase)?.read_to_end(&mut plain)?;
        Ok(plain)
    }

    #[test]
    fn a_file_opens_with_its_passphrase_only() {
        let plain = "-- Dump completed\nINSERT INTO t VALUES ('ไทย');\n".repeat(5000);
        let file = sealed(plain.as_bytes(), "correct horse battery");
        assert!(file.starts_with(b"age-encryption.org/v1\n-> scrypt "));
        assert!(!file.windows(6).any(|w| w == b"INSERT"));
        assert_eq!(
            opened(&file, "correct horse battery").unwrap(),
            plain.as_bytes()
        );
        let wrong = opened(&file, "correct horse batterY").unwrap_err();
        assert_eq!(wrong.kind(), "passphrase", "{wrong}");
    }

    #[test]
    fn a_cut_or_changed_file_is_a_read_error() {
        let plain = vec![7u8; 200_000];
        let file = sealed(&plain, "correct horse battery");
        // The last part cut off.
        let cut = &file[..file.len() - 1000];
        assert!(opened(cut, "correct horse battery").is_err());
        // Cut where a 64 KiB chunk ends: every part left is whole, but none says it is the last.
        let header = file.windows(4).position(|w| w == b"--- ").unwrap();
        let payload = header + file[header..].iter().position(|&b| b == b'\n').unwrap() + 1 + 16;
        let at_chunk = &file[..payload + 3 * (64 * 1024 + 16)];
        assert!(opened(at_chunk, "correct horse battery").is_err());
        let mut changed = file.clone();
        let middle = changed.len() / 2;
        changed[middle] ^= 1;
        assert!(opened(&changed, "correct horse battery").is_err());
        let mut header = file.clone();
        // A byte of the header's MAC line.
        let mac = header.windows(4).position(|w| w == b"--- ").unwrap() + 6;
        header[mac] = if header[mac] == b'A' { b'B' } else { b'A' };
        let damaged = opened(&header, "correct horse battery").unwrap_err();
        assert_eq!(damaged.kind(), "invalid", "{damaged}");
    }

    #[test]
    fn a_plain_file_is_not_taken_for_an_encrypted_one() {
        let plain = b"-- MySQL dump 10.13\n";
        let refused = opened(plain, "correct horse battery").unwrap_err();
        assert_eq!(refused.kind(), "invalid", "{refused}");
    }

    #[test]
    fn the_name_says_whether_a_file_is_encrypted() {
        assert!(is_encrypted(Path::new(
            "/b/Shop_shop_2026-12-15_101500.sql.gz.age"
        )));
        assert!(is_encrypted(Path::new("/b/X.DUMP.AGE")));
        assert!(!is_encrypted(Path::new(
            "/b/Shop_shop_2026-12-15_101500.sql.gz"
        )));
        assert!(!is_encrypted(Path::new("/b/age")));
    }

    #[test]
    fn a_new_passphrase_is_long_and_on_one_line() {
        assert!(check_new_passphrase("correct horse battery").is_ok());
        assert!(check_new_passphrase("รหัสผ่านภาษาไทยยาวพอ").is_ok());
        assert!(check_new_passphrase("short").is_err());
        assert!(check_new_passphrase(" correct horse battery").is_err());
        assert!(check_new_passphrase("correct horse\nbattery").is_err());
        assert!(check_new_passphrase("correct\thorse battery").is_err());
    }
}
