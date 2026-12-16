# 0052 — Encrypted backup files

## Status

Accepted. The owner accepted the method, `age` with a passphrase, on 2026-12-16. The owner chose "encrypted backup files" on 2026-12-12, from the gap list against Navicat ("Backups: restore over an existing database; encrypted backup files"). The restore half is [ADR 0049](0049-restore-over-a-database.md).

Three methods were put to the owner on 2026-12-14:

1. `age` with a passphrase kept in the Keychain (recommended);
2. `age` with a key file;
3. a password-protected zip.

On 2026-12-15 the owner said "ทำต่อ" ("carry on") without choosing. This record built the recommended method, so that it could be looked at; the owner accepted it on 2026-12-16 ("ตกลงใช้ age ครับ", "agreed, use age"). Only this module knows the method, so changing it later changes one module (see "Consequences"). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-15 (encrypted backups)".

## Context

- **Backup files are plain.** They hold the database's data, readable by anyone who can read the folder ([ADR 0021](0021-backups-with-dump-tools.md)). A folder on an external disk, or one that syncs to a cloud service, takes the data with it.
- **[BACKUP_RESTORE.md](../../BACKUP_RESTORE.md) listed what was planned** as "Encryption of backup files, with the key in the Keychain". [ADR 0010](0010-backup-scheduler.md) left the choice of library to this phase.

What the method had to meet:

- **Openable without PuriCat.** A backup is needed most when PuriCat, or the Mac, is gone. A format only PuriCat reads fails exactly then.
- **Openable on another Mac.** A Keychain item does not move with a disk of backups. What opens the files has to be something the user can keep elsewhere.
- **Unattended.** Scheduled backups run with no one at the Mac ([ADR 0021](0021-backups-with-dump-tools.md)), so the key must be readable without a prompt.
- **No home-made cryptography.**
- **Nothing plain in the backup folder, not even for a moment.** A `pg_dump` archive is written by `pg_dump` itself, to a path, so that it can seek in it.
- **No weaker checks on restore.** A restore checks the file before it loads anything ([ADR 0022](0022-restore-into-a-new-database.md)), and must still do so.

## Decision

### 1. The age format, with a passphrase

- **The file.** It is an ordinary [age](https://age-encryption.org/v1) file (`age-encryption.org/v1`), encrypted to a passphrase (scrypt). It is written by the `age` crate (MIT OR Apache-2.0). Any age tool opens it with the passphrase. The command is in [BACKUP_RESTORE.md](../../BACKUP_RESTORE.md).
- **Integrity.** age's payload is sealed in authenticated 64 KiB chunks, and the last chunk is marked. A changed byte, a cut file, or a file cut at a chunk boundary does not decrypt to its end. A changed header is refused before any data is read.
- **Names.** The file keeps its name and `.age` is added: `….sql.age`, `….sql.gz.age`, `….dump.age`. A restore reads the kind from the name before `.age`.
- **One module.** `crypt.rs` is the only code that knows the method: `writer`, `reader`, `check`. A key file instead of a passphrase would change those three functions and nothing that calls them.

### 2. One backup passphrase, in the Keychain

- **One per user.** There is one passphrase for every backup made from then on. It is kept in the Keychain under `PuriCat` / `backup/passphrase`, beside the connection passwords. The scheduled runner reads it the way it reads them: it is the same executable ([ADR 0021](0021-backups-with-dump-tools.md)).
- **Setting it.** It is set in the backup dialog the first time "Encrypt the file" is switched on, and typed twice.
- **Rules.** It needs at least 12 characters, on one line, with no space at either end, so that it can be typed at an age tool's prompt.
- **What the dialog says first.** Before it is saved, the dialog says that without the passphrase nobody can open these files, on this Mac or another, and that it should be kept somewhere else too.
- **It never comes back to the web view.** `set_backup_passphrase` writes it, and nothing reads it out. To read it again, use Keychain Access.
- **Changing it.** "Change passphrase…" sets a new one for the backups made from then on. Backups made before keep the passphrase they were made with: PuriCat does not re-encrypt files.

### 3. Encrypting: as the dump streams, or from the private folder

- **A SQL dump** goes from the tool through gzip, when asked, and then age into the unfinished file. Nothing plain is written anywhere. The check for the closing line reads the plain stream on its way.
- **A PostgreSQL archive** is written by `pg_dump` into PuriCat's private temporary folder, the one already used for MySQL's option file: mode 0700, removed when the run ends, whatever the outcome. It is listed there by `pg_restore`, then encrypted into the unfinished file in the backup folder. The unfinished file only ever holds ciphertext. While it is made, the archive in plain takes space on the system disk.
- **A backup to encrypt with no passphrase saved is refused**, with the reason, and no file is made.
  - For a scheduled run, this is a failed run in the history and a notification.
  - It is never made plain instead.
- **The choice is part of the database's backup settings.** A new column, `backup_jobs.encrypt`, is added by migration 6. It is remembered like the folder and the format. A schedule that is on follows it.
- **The backup made first in a restore over a database** follows the target's settings: encrypted when that database's backups are.

### 4. Restoring: the passphrase first, then the usual checks

- **The order.**
  1. The passphrase is checked against the file's header before anything else: before a database is created, before the backup made first, and before any load.
  2. The usual checks of [ADR 0022](0022-restore-into-a-new-database.md) and [ADR 0049](0049-restore-over-a-database.md) then run on the plain contents.
- **A SQL dump** is decrypted as it is read: once to check its closing line, and again into the client.
- **An archive** is decrypted whole into the private folder, where `pg_restore` lists it and loads it from a file it can seek in. A file that was cut or changed fails there, before anything loads.
- **Which passphrase.** The saved passphrase is tried first, and the dialog says so. When none is saved (a new Mac), or the saved one does not open the file (it was changed since), the dialog asks for the passphrase the file was made with.
  - The typed passphrase is checked, which takes about a second, before Restore or Replace can be pressed.
  - It is sent with the restore and not kept.
- **A wrong passphrase** is an error of its own kind (`passphrase`), so the dialog can ask again.
- **Checking a passphrase is a command of its own.** `check_backup_passphrase` takes a run of this connection's history and never a path. Each try costs about a second of scrypt.

## Alternatives considered

| Option | Why not |
|---|---|
| `age` with a key file (owner's option 2) | A file that must be kept as carefully as the backups, and found again on a new Mac; a lost key file loses every backup. A passphrase can be written down. The module boundary keeps this open |
| A password-protected zip (owner's option 3) | ZipCrypto is broken. AES zip (WinZip AE-2) authenticates only per file, and macOS's own Archive Utility does not open it. It adds a container around a single file for nothing |
| A random key in the Keychain only, never shown | The backups would die with the Keychain: the new-Mac case, the one backups are for |
| Our own format (ChaCha20-Poly1305 + Argon2) | Home-made cryptography, and openable by PuriCat only |
| GPG (`gpg --symmetric`) as an outside program | Another tool for the user to install. The OpenPGP format carries much more than is needed |
| `pg_dump` writing the archive to its standard output | No offsets in the archive. `pg_restore` then cannot always restore out of order from a stream, and `--list` needs a whole pass first. The private folder is simpler and is what `pg_dump` expects |
| Re-encrypting old backups when the passphrase changes | It rewrites every file, and it fails half way on a disk that is not mounted. Old files keep their passphrase, and the restore asks for it |

## Consequences

**What was added.**
- New core module `crypt.rs`, and new error kind `passphrase`.
- New commands `set_backup_passphrase` and `check_backup_passphrase`. `restore_backup` and `restore_over` take an optional passphrase.
- Migration 6: `backup_jobs.encrypt`.
- New dependency `age` 0.13 (MIT OR Apache-2.0), without default features. It brings about 85 crates: the RustCrypto primitives, scrypt, and i18n-embed with fluent for age's own messages. Their licences are MIT, Apache-2.0 or BSD; see [LICENSES.md](../../LICENSES.md).
- No new Tauri capability, and no change to the Content-Security-Policy.

**What it costs.**
- An encrypted archive needs room for a plain copy on the system disk while it is made and while it is restored.
- Each encryption and each passphrase check takes about a second of scrypt. scrypt's work factor is set on the Mac that encrypts: a file made on a much faster Mac may need more than a slow one allows, and that is reported as such.

**What is not done.**
- Re-encrypting old files when the passphrase changes.
- Showing the saved passphrase in PuriCat.
- A passphrase per connection or per database.
- A key file.
- Encrypting a file made before encryption was turned on.

**What was verified.**
- Live tests on MySQL 9.3 and PostgreSQL 16.13, on both formats:
  - nothing of the data readable in the file;
  - a wrong passphrase and a cut file load nothing;
  - the backup folder never holds anything but the encrypted file;
  - the stock `age` 1.3.2 command decrypts PuriCat's files, and what it gives restores.
- Unit tests of the format: a changed byte, a cut at a chunk boundary, a changed header.
- An end-to-end stage through the window.
