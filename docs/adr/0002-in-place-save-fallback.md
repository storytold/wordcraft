# Backed-up in-place save fallback on network volumes only

Some network shares (Windows SMB/NAS servers granting Create + Write without Delete, or Unix
CIFS/GVFS/FUSE/sticky-bit shares) allow creating and writing a file while refusing both atomic
`rename` over an existing file and moving the original aside (#10034). When both replacement paths
fail for an ordinary, unencrypted document save, the only way to save over that existing path is
to open the destination and write the new bytes in place.

Writing in place gives up atomic replacement: a crash or power loss mid-write leaves the
destination half-written on disk. Because of that risk, WordCraft limits in-place writes with
four rules:

1. **Confirmed network volumes only.** A save checks the destination volume first (`GetDriveType`
   `DRIVE_REMOTE` or UNC path on Windows; `fstatfs` network filesystem magic or network FUSE
   mount on Linux; `!MNT_LOCAL` via `fstatfs` on Apple and BSD). Local disks (NTFS, APFS, ext4,
   tmpfs) and unknown volumes fail closed and are never written in place: when an antivirus scanner,
   search indexer, or Explorer holds a local file without `FILE_SHARE_DELETE`, the save fails
   safely and leaves the original bytes untouched.
2. **Ordinary unencrypted document saves only.** Password-encrypted saves use `AtomicOnly` so
   plaintext never reaches a backup or move-aside path. Exports, `copy: true` saves, PDFs, and
   public checked writers use `ReplaceOnly` so hard links stay isolated. Symlinks, read-only files,
   and read-only folders refusing sibling staging still refuse in-place writes.
3. **Exclusive lock and writer exclusion.** Before backing up or writing, the fallback opens the
   existing regular file without following symlinks (`O_NOFOLLOW | O_NONBLOCK` with bounded
   `try_lock` retries on Unix; `FILE_SHARE_READ` write-exclusion on Windows), re-runs any
   `ifUnchanged` check on the open handle, and refuses conditional saves on Unix where concurrent
   non-locking writers cannot be excluded.
4. **Persistent per-user recovery backup.** Before overwriting the destination, WordCraft copies and
   synchronizes the original bytes into `backup.bin` alongside `manifest.json` under the
   persistent per-user recovery folder (`<recovery_root>/in-place/<id>/`, never `std::env::temp_dir()`).
   After a successful write and verification, `manifest.json` is deleted first so any transiently
   orphaned `backup.bin` / `staged.bin` files are swept on the next recovery scan. If a crash or
   unrecoverable write failure interrupts the save, desktop recovery (`File › Recover`) discovers,
   offers to restore, and discards those backups.
   A failed write puts the old bytes back only if the file holds nothing that this write could not
   have left; otherwise it is left as it is and the old and new copies are kept. On Unix a change in
   the moment between this check and the restore is not detected.

## Considered options

- **Keep atomic replacement everywhere**: safe against tearing on crash, but leaves users unable to
  save existing documents on Create+Write-no-Delete SMB/NAS shares.
- **Allow in-place fallback on any filesystem**: fixes no-delete shares, but exposes local NTFS/ext4
  documents to tearing whenever a local viewer or scanner temporarily blocks `rename`.
- **Network-only backed-up in-place fallback registered with recovery**: local disks never
  overwrite in place—they replace atomically via `rename`, or if overwrite-in-rename is refused,
  move the original aside into an exclusive sibling backup folder (`.wordcraft-save-backup-dir-*.tmp/backup.orig`)
  before installing the staged file (if interrupted in that window, the original remains intact in
  that sibling folder and the staged copy remains in its sibling `.wordcraft-save-*.tmp` file).
  Only confirmed no-delete network shares fall back to backed-up in-place writes with persistent
  crash recovery.
