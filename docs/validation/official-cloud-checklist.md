# Official reMarkable cloud: manual checklist

| Prerequisite | Requirement |
|---|---|
| When | Not run in M1. Run before the official cloud is offered as supported |
| Account | A throwaway official account and a tablet paired to it; never a real account. Steps 9 and 10 need Connect (archiving is a Connect feature, R1 §3); step 10 also needs an account without it |
| Build | Paperline debug build at the commit under test: DEBUG events go to stderr and to `$XDG_STATE_HOME/paperline/logs` |
| Profile | `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME` and `XDG_CONFIG_HOME` set to subdirectories of one new empty directory |
| Server | "reMarkable cloud", with `server.auth_url` and `server.sync_url` unset |
| Writes | Paperline writes nothing to the cloud (M1 has no write path); steps 7, 9 and 13 change the throwaway library from the tablet or my.remarkable.com |
| Results | `docs/validation/official-cloud-results.md`: date, Paperline commit, account type (Connect or not), one line per step. No account name, e-mail, document name or document count |
| Events | Debug events named below by their message; fields as `name=value` |

| # | Step | Command or action | Expected result | Feeds |
|---|---|---|---|---|
| 1 | Pair | First run → "reMarkable cloud" → the 8-character code from my.remarkable.com | `Paired`; `sync request` `kind=POST` to `/token/json/2/device/new` then `/token/json/2/user/new`, both `status=200`; the device token is in the keyring. Record whether `deviceDesc` `desktop-linux` needed a desktop-specific code page | ACC-01; R2 §10 Q4 |
| 2 | Token claims | Read the `user token claims` event | Record `exp_minus_iat_s`, `scopes` (with `scopes_more`), `level` and `tectonic`; a claim shown as `Other` exists but is not a short word, so its value is not logged. `refresh_in_ms` is 80 % of `exp_minus_iat_s` × 1000 when `exp_minus_iat_s` is at least 60; a shorter positive one gives 48000 (the 60 s minimum), and `exp_minus_iat_s=None` (no `exp` or `iat`) or a value of 0 or less gives 2880000 (the 1 h default) | R2 §2.5, §10 Q3; LIB-14 |
| 3 | Root pointer | First poll: the `root pointer` event | `schema` 3 or 4; `generation` a large opaque integer; `empty=false`. Record `deleted_immutable_action` (`Absent`, `Null`, `Word("…")` or `Other`) | §6.2; R2 §3.2, §7, §10 Q6 |
| 4 | `rm-filename` | `sync request` events whose `path` starts `/sync/v3/files/` | No `status` 400 or other 4xx (a 404 only in step 9) | R2 §3.5 |
| 5 | Root line file counts | After the first full mirror, search for the WARN events `root line's file count disagrees with its document index` and `document index longer than its root line's file count allows` | Neither appears: every root line's declared file count equals its document index's line count (the mirror weights its index byte budget by it). Otherwise record the event's fields (`doc`, `declared` and `lines` for the first, `doc`, `declared` and `weight` for the second) and file an issue | §6.2; B4 |
| 6 | Library | Compare the library with the tablet | Every document, name, folder and page count matches | §7.1 |
| 7 | Notifications | Sync a change on the tablet while Paperline is open | A `root pointer` event within a few seconds of the tablet's sync, then the change in the library | §6.6 |
| 8 | Socket cadence and pings | Leave Paperline open and idle for 30 minutes; read every `notification socket ended` event | Every `ended` is `Broken` or `ClosedByServer` (and `Stopped` when Paperline quits); record the `lasted_ms` values (the cloud's drop cadence, R2 §6). `ended=Dead` with `lasted_ms` near 65000 (45 s idle + 20 s without a frame after the ping, `notify.rs` "Keepalive") means the cloud does not answer client pings: file an issue to give the official cloud kernel TCP keepalive instead of the pong deadline (a per-`ServerKind` switch; not built while this is unverified, so both servers use the pong deadline); until then each such end costs one reconnect and one poll | §6.6; P22 |
| 9 | Archived document | Archive one document (cloud-only) on the tablet or my.remarkable.com, then Sync now | Its blob GETs answer `status=404` and the library shows the archived marker. Record what the cloud returns (a 404, a `.metadata` key, blobs still served); if it is not a 404, file an issue to change `ServerKind::missing_blob_state` | VIEW-13 [I] |
| 10 | Cloud-limit warning | Pair an account without Connect, then one with it | The warning shows without Connect and not with it. Record which of the candidate signals told them apart: `docedit` and `sync:fox` in `scopes` (R1 infers Connect from `docedit`), and `level`. If `cloud_limit_warning`'s rule (a `connect` level vetoes it; otherwise `sync:fox` or another non-blank `level` shows it) disagrees, file an issue | LIB-14 [I] |
| 11 | Region | Compare `tectonic` (step 2) with the sync host | Root and blob GETs on `eu.tectonic.remarkable.com` answer 200. If `tectonic` is not `eu` and they fail, record it: the sync host must then follow the claim (`ServerKind::official_default`) | R2 §1.1 [I]; ACC-10 |
| 12 | Token refresh | Keep Paperline open past `refresh_in_ms` | The next `sync request` POST to `/token/json/2/user/new` comes about `refresh_in_ms` after the previous one; no `status=401` on any GET | §6.1 |
| 13 | Rate limiting | Upload 100+ synthetic documents to the throwaway account, then let Paperline mirror them | No `status=429`; after one, the next try waits at least its `Retry-After`, and "Server busy" shows after three | §13.1 |
| 14 | Read-only proof | Every `sync request` event of the run | `kind` only `GET`, `POST` or `WS`; every POST `path` is `/token/json/2/device/new` or `/token/json/2/user/new`; my.remarkable.com shows no document changed by Paperline | M1 read-only rule |
| 15 | Unpair | Settings → Unpair | The keyring item is gone; the device stays listed on my.remarkable.com until removed there (remove it) | ACC-05 |
