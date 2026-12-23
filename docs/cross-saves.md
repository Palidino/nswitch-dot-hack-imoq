# Cross saves (GitHub gist)

A player's memory card folder is kept in a secret gist on their own GitHub
account, so a game saved on the Vita goes on on the Switch, Android or PC
port, and back. Everything platform-neutral is in piney_apples's
`crates/piney-cloud`; each port adds its screens and two hooks. The Switch's
are in `crates/switch-step/src/cloud.rs` (the flow, the Vita's with
"Switch" for "Vita") and `src/ui.rs` (its screens); the Vita's in
vita-dothack's `crates/vita-step/src/cloud.rs`. This page is the Vita's,
with the Switch's notes added.

## What the player does

1. At the first boot the port offers the link: **Link GitHub**, **Not
   now**, **Don't ask again**. Holding SELECT (− on the Switch)
   as the game starts brings the cross-save menu back: link, unlink, sync,
   play without syncing.
2. Linking shows a code. On a phone or PC the player opens
   `github.com/login/device`, types the code and authorizes
   ".hack cross saves" (the OAuth app, client ID `Ov23lizyMnG2ucz6LzKO`,
   device flow on). The console polls until GitHub hands it a token. The
   token's only scope is `gist`, so it cannot see the player's
   repositories.
3. From then on, every boot syncs before the game starts. Each save the
   game makes is uploaded a few seconds after its last card write.

## The gist

The gist is secret and found by its marker file, so a second console finds
the first one's gist and doesn't make a new one:

- `piney-cross-save.json`: the marker and index (`piney_cloud::Meta`).
  For each volume folder it holds the folder's hash, the device that
  uploaded it and when (Unix seconds by that device's clock, only for
  showing).
- `<folder>.card`, one per volume: `BASLUS-20267DOTHACK.card` (Infection),
  then `20562` (Mutation), `20563` (Outbreak) and `20564` (Quarantine).
  Each holds the whole save folder (index, slots, sidecars and anything
  else in it), packed (`PINEYCARD1`, then name / length / bytes for each
  file), gzipped and base64. The index and slots travel together, so a
  card can't end up half synced. Empty slots compress to almost nothing.

Each upload is a gist revision, so older saves can be recovered from the
gist's history on github.com.

The port's button shortcuts (`piney-settings.txt`, `piney_fieldui::quick`)
are kept in the volume's save folder and travel in its `.card`, but
`bundle::RIDING` leaves them out of the folder's hash: changing them is no
change to sync, so they go up with the next save and come down with it.
A downloaded copy without them (from a build before them) keeps the
console's own.

## Which way a volume goes

The decision uses hashes, never clocks, because consoles' clocks drift.
Each console keeps `synced.json`, the hash of each volume as it was at its
last sync. Comparing this console's copy, the gist's copy and that last
hash:

| this console | gist | → |
|---|---|---|
| same as the gist | | nothing |
| changed since the last sync | unchanged since it | upload |
| unchanged since the last sync | changed | download |
| changed | changed | the player chooses |
| none | some | download |
| some | none | upload |

A console that has never synced counts as having changed, so if its folder
differs from the gist's the player is asked. Before a download replaces a
folder, this console's copy is backed up in `backups/` (the last 5 for each
folder). The new folder is written beside the old one and then swapped in.

During play only uploads happen (`Cloud::push`). Downloads and conflicts
wait for the next boot, while the game isn't reading the card.

## On the console

The sync's folder (`ux0:data/dothack/cloud/` on the Vita,
`sdmc:/switch/dothack/cloud/` on the Switch) holds:

- `link.json`: the token, the GitHub login and the gist's id;
- `synced.json`: the hashes above;
- `backups/`;
- `no-prompt`: present when the player chose "Don't ask again".

Unlinking deletes `link.json` and `synced.json`. The player removes the
app's access on GitHub under Settings → Applications → Authorized OAuth
Apps.

## Porting it (Switch, Android)

1. Depend on `piney-cloud`. It uses `ureq` with rustls, `ring`'s crypto and
   webpki-roots' root certificates, so it needs no OpenSSL and no system
   certificate store.
   - **ring on the Switch:** ring lists `horizon` only for 32-bit ARM
     (the 3DS), so its AArch64 assembly is left out and the link fails.
     `port/switch/build.sh` builds a copy of the registry's ring with
     `horizon` added to its Linux-ABI list (AArch64's ABI is the same),
     by `--config patch.crates-io.ring.path=...`, as the Vita does. ring's
     random bytes come from getrandom 0.2, which also lists horizon only
     for the 3DS: switch-step registers libnx's `randomGet`
     (`register_custom_getrandom!`, horizon.rs). The sockets
     (`socketInitializeDefault`) are opened before the first request.
   - **ring on Android:** Android is on ring's Linux ABI list, so nothing
     extra is needed.
   - **ring on the Vita:** ring doesn't list the Vita, so
     `port/vita-step/build.sh` builds a copy of the registry's ring with
     `vita` added beside `horizon`, using
     `--config patch.crates-io.ring.path=...`.
2. Make `Cloud::new(<port's cloud folder>, <card folder>, "<device name>")`.
   The card folder is the one whose subfolders are the volumes' save
   folders, the same `FilesCard` folder the game uses.
3. Before the game starts:
   - not linked (`cloud.link()` is `None`) and `!cloud.prompt_off()`:
     offer the link;
   - link: call `github::device_code(github::CLIENT_ID)`, show its
     `user_code` and `verification_uri`, call `github::poll` every
     `interval` seconds until `Poll::Token`, then `cloud.finish_link(&Api::new(token), &token)`;
   - linked: `cloud.check(&api)`, ask the player about each
     `check.conflicts()` (show `remote.describe()`), then
     `cloud.apply(&api, &check, &mut |v| choice)`;
   - errors: `Error::Offline` means play on with the local saves;
     `Error::Unauthorized` means offer to link again.
4. While playing: watch `piney_desktop::card::WRITES`, a counter the card
   bumps on every write. Once it has stayed still for a few seconds, call
   `cloud.push(&api)` on a background thread. The calls block (10 s to
   connect, 60 s overall), so keep them off the game's thread.

`examples/zen.rs` in piney-cloud checks HTTPS to GitHub and that the OAuth
app hands out device codes. It touches no account.
