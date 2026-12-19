# M1: tablet backup verified by hash on a real tablet

Task F6 (DEV-03, spec §11.4, the M1 exit criterion "A tablet backup is verified by hash on a real tablet").

| | |
|---|---|
| Date | 2026-12-15 |
| App commit | `ee6c398` (a development build: the Settings screen and the device controller are the product's own; the sync account was a test seam, because the tablet card opens only in a paired installation) |
| Tablet | reMarkable 2, software 3.27.1.0 |
| Route | discovery on the local network, host key compared with a separately recorded fingerprint before it was trusted, password login, SFTP |
| Result | verified: yes, no mismatches |
| Cross-check | `crosscheck: 20/20 match` (`scripts/validation/backup-crosscheck.sh`: the OpenSSH client and the tablet's own `sha256sum`, independent of the app) |
| Writes to the tablet | none: SFTP reads and the fixed read-only commands of Task D4 |

The first run ended unverified, as it should: one file changed between its checksum and its copy. It was the tablet software's own search index, which is rewritten in the background after the tablet was used. Every other file matched. A second run on the idle tablet verified. Copying again only the files that changed, instead of repeating the whole backup, is a follow-up.

## Facts phase D had left to a real tablet

From `scripts/validation/tablet-facts.sh`, read-only:

| Question | Answer on software 3.27.1.0 |
|---|---|
| `find`, `du`, `sha256sum` | BusyBox |
| `find -type l` | works |
| `du -sk` separator | tab |
| `sha256sum` of a name with a backslash | printed raw (the BusyBox form, not GNU's escaped form) |
| `/usr/local` | absent |
| Mounts below the backup roots | none |
| "Reading checksums on the tablet" phase | 10 to 60 seconds |
| Copy throughput over Wi-Fi | under 2 MiB/s; many small files, copied one after another |
| A name the destination rejects | none reported |

These match phase D's assumptions: no constant or data file changes. The model strings of other tablets cannot be confirmed with one reMarkable 2 and stay `[I]`.
