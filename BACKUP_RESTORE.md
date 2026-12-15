# Backup and restore

**Status: backups are built, plain or encrypted; a restore into a new database and a restore over an existing one are built.** PuriCat makes a backup of one MySQL or PostgreSQL database with the vendor's own dump tool, when you ask and on a schedule, into a folder you choose, and can encrypt it with a passphrase. It can load one of its backups into a **new** database on the same connection, so that you can look at it beside the original, or **over a database that exists**, after you typed its name and, by default, after a backup of it. The decision records are [ADR 0021](docs/adr/0021-backups-with-dump-tools.md) (backups, which builds on [ADR 0010](docs/adr/0010-backup-scheduler.md)), [ADR 0022](docs/adr/0022-restore-into-a-new-database.md) (restore into a new database), [ADR 0049](docs/adr/0049-restore-over-a-database.md) (restore over a database) and [ADR 0052](docs/adr/0052-encrypted-backups.md) (encrypted files).

**Verified on one pair of versions**: `mysqldump` and `mysql` 9.3.0 with MySQL 9.3.0, and `pg_dump`, `pg_restore` and `psql` 16.13 with PostgreSQL 16.13, on macOS. Until you have restored one of your own backups, treat it as untested: only a restore proves a backup. [TESTING.md](TESTING.md) says what was run.

A dump is a snapshot of one database at the time it ran. It is not a replacement for server-side physical backups or point-in-time recovery.

## What you need

| Engine | Tool | Where it comes from |
|---|---|---|
| MySQL | `mysqldump`; to restore, `mysql` next to it | MySQL's client tools, for example `brew install mysql-client` |
| MariaDB | `mariadb-dump` (or MariaDB's `mysqldump`); to restore, `mariadb` or `mysql` next to it | MariaDB's client tools. MySQL's `mysqldump` is used with a warning when it is the only one found |
| PostgreSQL | `pg_dump`, and `pg_restore` next to it; to restore a SQL dump, `psql` next to it | PostgreSQL's client tools, for example `brew install libpq`. **`pg_dump` must not be older than the server** |
| SQLite, SQL Server | — | No backup in PuriCat. A SQLite database is one file: copy it while nothing writes to it |

The tools are not shipped with PuriCat. The backup dialog shows which tool it found, its version and the server's, and says what is missing.

## Making a backup

Right-click a database → **Back up…**

- **Folder.** "Choose…" opens the system's folder dialog. The first offer is `Documents/PuriCat Backups`. The choice is remembered for that database.
- **File.** `<connection>_<database>_<date>_<time>.sql.gz`, or `.dump` for a PostgreSQL archive; `.age` is added when the file is encrypted. Readable by you only. An existing file is never overwritten.
- **Format.** SQL statements, gzipped unless you switch that off. For PostgreSQL the default is its own archive format, which is compressed and can be restored in parts.
- **Encrypt the file.** Off unless you switch it on; see "Encrypted backups" below.
- **Back up now** shows the size so far and can be stopped. A backup that fails or is stopped leaves no file.

A file is given its name only after the tool finished without error and the dump was checked: a SQL dump must end with the tool's closing line, an archive must be listed by `pg_restore`.

## Encrypted backups

Switch on **Encrypt the file** in the backup dialog. The file is then an [age](https://age-encryption.org/v1) file, encrypted with a passphrase: nothing of the database can be read from it without the passphrase.

**The passphrase.**
- **One for all your backups.** It is set the first time you switch encryption on: typed twice, at least 12 characters, on one line.
- **Where it is kept.** PuriCat keeps it in the macOS Keychain (item `PuriCat`, account `backup/passphrase`). Scheduled backups read it from there.
- **Keep a copy somewhere else too**, on paper or in a password manager. The Keychain does not travel with a disk of backups. Without the passphrase, nobody can open these files: not PuriCat, and not you on a new Mac. PuriCat does not show it again; Keychain Access does.
- **Changing it.** **Change passphrase…** sets a new one for the backups made from then on. A backup made before keeps the passphrase it was made with, and a restore of it asks for that one.

**What changes with encryption.**
- **The file name** ends in `.age`: `….sql.gz.age`, `….dump.age`.
- **A SQL dump** is encrypted as it comes from the tool.
- **A PostgreSQL archive** is first written in PuriCat's private temporary folder on the system disk, then encrypted into your folder, and the plain copy is removed. It needs room on the system disk for one plain copy while it is made. Your backup folder never holds the plain archive.
- **A backup that is set to be encrypted is never made plain.** If no passphrase is saved, it is refused, and a scheduled one is a failed run with a notification.
- **Making and opening an encrypted file** takes about a second longer: the passphrase is stretched with scrypt, so that guessing it is slow.

**Restoring an encrypted backup.**
- **With the saved passphrase.** The restore dialog tries it first. If it opens the file, nothing more is asked.
- **Otherwise** (no passphrase saved on this Mac, or one changed since), the dialog asks for the passphrase the backup was made with. **Check** tries it before **Restore** or **Replace** can be pressed.
- **A wrong passphrase, or a file that was changed or cut short, loads nothing.** The passphrase is checked before a database is created or a backup is made first. The whole file is checked before anything is loaded.

## What a backup contains

| Included | Not included |
|---|---|
| Table definitions and data | Users, roles and their passwords |
| Indexes, constraints, views | Server configuration |
| Routines, triggers and events (MySQL); functions and sequences with their values (PostgreSQL) | Other databases on the server |
| | Privileges granted to roles that do not exist on the target |
| | Binary logs / WAL: no point-in-time recovery |

MySQL's transactional (InnoDB) tables are dumped as one consistent snapshot, without locking them. Tables of other storage engines (MyISAM) are read without a lock and may not match each other if something writes during the dump.

## Scheduled backups

In the same dialog: **Every day** or **Weekly**, a time, and how many scheduled backups to keep.

- Saving a schedule installs a small background runner for your user in macOS (a LaunchAgent, `~/Library/LaunchAgents/com.purivaro.puricat.backups.plist`). macOS tells you that a background item was added. It starts PuriCat's own program, without a window, at the scheduled times, **also while PuriCat is closed**. Removing the last schedule removes the runner.
- The dialog shows the next time only when the runner is really installed. Otherwise it says that the schedule will not run.
- A failed run is in the history with its reason, and macOS shows a notification.
- After each scheduled backup that was kept, older scheduled backups of that database beyond the number to keep are deleted (7 unless you change it; 0 keeps all). **Backups you made by hand are never deleted.**

### When a scheduled backup does not run

| Situation | What happens |
|---|---|
| Mac asleep or powered off at the scheduled time | Nothing runs. After it wakes, the missed backup runs once, not once per missed day |
| You are logged out, or the login keychain is locked | The runner cannot read the password; the run fails and is recorded |
| The dump tool is missing or older than the server | The run fails with that reason |
| The server cannot be reached (VPN down) | The run fails; nothing is tried again before the next scheduled time |
| The folder is missing (an external disk that is not plugged in) | The run fails; nothing is deleted |
| PuriCat was moved or deleted | Open PuriCat once after moving it: it points the runner at the new place. After deleting it the runner starts nothing; remove the file in `~/Library/LaunchAgents` by hand |

The runner's own log is `backup-runner.log` in PuriCat's settings folder (`~/Library/Application Support/com.purivaro.puricat/`).

## Restoring a backup into a new database

In the backup dialog, every backup in the history that still has its file has **Restore…**

- **The only thing to choose is the name of a new database.** The name offered is the source's with when the backup was made, for example `shop_restored_20261119_1405`. A name that is taken is refused: nothing that exists is replaced, on any server, by this feature.
- **What will run is shown first**: the `CREATE DATABASE` statement, and the program that loads the backup (`mysql`, `psql` or `pg_restore`, the one installed next to the dump tool) with its version.
- On MySQL the new database gets the default character set and collation of the database the backup came from, while that one is still on the server.
- A SQL dump shows how much of the file was read; an archive is read by `pg_restore` itself and shows the time only. **Stop** ends the load.
- Afterwards the new database is in the list on the left. Look at it before you rely on it.

What is restored is the file PuriCat wrote, and only that:

- A backup of the history, from this connection, whose file is still there and still has the size that was recorded. A file that changed size since it was made is refused.
- A SQL dump is read to its end first and must end with the dump tool's closing line; an archive is listed by `pg_restore` first. A file that is not whole loads nothing.

When a restore fails or is stopped:

| Engine | What the new database holds |
|---|---|
| PostgreSQL | Nothing. The load is one transaction (`--single-transaction`), ended by the first error |
| MySQL | What was loaded up to then. MySQL commits each `CREATE TABLE` as it goes; a load cannot be undone |

In both cases the database that was created for the restore is still there, and the message says so. PuriCat does not drop it by itself: drop it from its menu (**Drop database…**) before trying again with the same name.

Not possible in PuriCat: restoring onto another connection, restoring a file PuriCat did not make. A read-only connection cannot restore. A restore is not recorded in the history.

## Restoring a backup over a database that exists

In the same dialog, choose **A database that exists**:

- **Choose the database to replace.** Nothing is chosen for you, not even the database the backup came from (it is in the list, marked). The server's own databases are not offered.
- **What will run is shown first**: the backup of it that is made before, and the program that loads the backup. Also how many tables and views the database holds now.
- **What is replaced**: each table, view and routine in the backup replaces the one of its name, rows included. **What the backup does not hold stays as it is**: a table created after the backup is still there afterwards. The database itself is not dropped: its owner, grants, settings and character set stay.
- **Back up “…” first** is ticked when the dialog opens. That backup goes into the folder of the database's own backups or, if it has none, into the folder of the backup you restore. It is gzipped SQL on MySQL and an archive on PostgreSQL, and it is in the history as a backup made by hand (never deleted by retention). If it fails or is stopped, nothing is loaded. On a Production connection, unticking it shows a warning.
- **Type the database's name** to confirm. While tabs of that database have unsaved changes or an open transaction, the restore cannot start.
- Afterwards, the database's open tabs and its tree on the left are read again.

When a restore over a database fails or is stopped:

| Engine | What the database holds |
|---|---|
| PostgreSQL | What it held before. The archive's drops and the load are one transaction, ended by the first error |
| MySQL | What was loaded up to then is replaced, the rest is as it was. A load cannot be undone: restore the backup made first to go back (the message names its file) |

What cannot be restored over a database:

- **A PostgreSQL backup in SQL format.** `pg_dump` writes nothing that removes what is there, so the load would stop at the first table. Restore it into a new database, or make backups in PostgreSQL's own format (the default).
- **A PostgreSQL database with something that depends on the backup's tables** and is not in the backup, such as a view or a table created after the backup in one of its schemas. The server refuses to drop the table or the schema it depends on, and nothing changes. The message names the object; drop it first, or restore into a new database.
- **MySQL in use.** A load waits for the locks of whoever is using a table it replaces; **Stop** ends it.

## Restoring a backup by hand

For what PuriCat does not do: a file PuriCat did not make, another server, a PostgreSQL SQL dump over a database. Restore into a **new, empty database** first, and look at it, before anything else. Replace the names in capitals.

An encrypted backup (`….age`) is decrypted first with the [age](https://github.com/FiloSottile/age) command (`brew install age`). It asks for the passphrase and gives the file as it was before it was encrypted:

```sh
age --decrypt -o BACKUP.sql.gz BACKUP.sql.gz.age
```

Then restore that file as below. Delete the decrypted copy when you are done: it is not encrypted.

MySQL (`.sql.gz`, or `.sql` without the `gunzip`):

```sh
mysql -h HOST -u USER -p -e 'CREATE DATABASE restored_copy'
gunzip -c BACKUP.sql.gz | mysql -h HOST -u USER -p restored_copy
```

PostgreSQL archive (`.dump`):

```sh
createdb -h HOST -U USER restored_copy
pg_restore -h HOST -U USER --no-owner -d restored_copy BACKUP.dump
```

PostgreSQL SQL dump (`.sql.gz`):

```sh
createdb -h HOST -U USER restored_copy
gunzip -c BACKUP.sql.gz | psql -h HOST -U USER -d restored_copy --set ON_ERROR_STOP=1
```

These are the commands PuriCat's own tests use to check its backups. A restore is not atomic: if it stops half way, the target holds what was restored up to then.

## Where things are kept

| What | Where |
|---|---|
| Backup files | The folder you chose. PuriCat keeps no copy |
| The settings of each database's backups, and the history of runs | PuriCat's settings database (`backup_jobs`, `backup_runs`). The history holds the last 2,000 runs; dropping an entry does not delete its file |
| Passwords | The macOS Keychain, as for connecting. During a MySQL backup the password is in a file only you can read, in a private temporary folder, and is removed when the run ends |
| The backup passphrase | The macOS Keychain (`PuriCat` / `backup/passphrase`). While an encrypted PostgreSQL archive is made or restored, a plain copy of it is in the same private temporary folder, and is removed when the run ends |

A backup that is **not encrypted** can be read by anyone who can read the folder: choose the folder accordingly, especially on an external disk or in a folder that syncs to a cloud service, or switch encryption on.

## Planned, not built

- **A restore of a file PuriCat did not make**, treated as an untrusted SQL script, and **onto another connection**. (Built: into a new database and over an existing one, above, both of PuriCat's own backups on the same connection. No AI tool can start a restore: they look up, read and propose SQL only.)
- **A list of what stays** before a restore over a database: the tables and views it holds that the backup does not.
- **A record of restores**, and a checksum of every backup in the history, so that a changed file is known by more than its size.
- **Encryption, more of it**: a key file instead of a passphrase; a passphrase per database; encrypting a file that was made plain; re-encrypting old files when the passphrase changes. (Built: one passphrase in the Keychain, above.)
- **A restore test as an action**: restore into a scratch database and compare, as PuriCat's own tests do.
- **SQL Server**: `BACKUP DATABASE` writes to a path on the server, not on this computer. It will be offered as a separate, clearly labelled strategy.
- **Windows**: Task Scheduler with the same runner.
- Backups of several databases at once, a time limit for a scheduled run, retention by age.
