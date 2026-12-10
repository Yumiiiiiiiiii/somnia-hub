# SECURITY

Somnia Hub is an independent tool, not an official Somnium Space product. This file records what the app
does and does not do, and the safeguards that are implemented and tested.

## Scope and trust boundaries
- Native egui app: no WebView, no embedded web content, no IPC surface. (The legacy Tauri build in `app/` used a
  restricted capability set and `default-src 'self'` CSP.) Network access happens only in Rust; fonts are read from the OS.
- Network destinations: the official SDK ZIP URL (`imprt.somnium.space`), package registries the user names
  (https only; `packages.unity.com` for lookups), and the Unity CLI's own downloads. The app never talks to the
  Somnium Space Platform, login or upload APIs (ToS §7.1) and never rehosts the SDK.
- No telemetry. Logs stay in the app data folder (tracing-appender, rotated).

## Files and projects
- Archive extraction (`security::safe_extract`): every entry is validated before anything is written
  (zip-slip, absolute paths, drive colons, NUL, reserved Windows names, trailing dot/space, symlink entries),
  with caps on entry count, total size and compression ratio. Entries that overrun their declared size abort.
  Tests: `security::tests`.
- Downloads (`download.rs`): https only (loopback http only inside tests), `.part` file + SHA-256 + atomic rename,
  Range resume, cancel. The official SDK ships no checksum; integrity is size + ETag/Last-Modified consistency.
- `packages-lock.json` is never written. `manifest.json` edits keep unknown keys and order, are atomic
  (temp file + rename) and are preceded by a snapshot (30 kept). Edits are refused while Unity has the project open.
- Backups: the destination may not be inside the project; restore refuses a non-empty destination; the backup
  commands accept only `*.zip` files directly inside the backup folder.
- Project operations: names are validated single path components; move/copy/rename refuse existing destinations and
  destinations inside the source; deleting files goes to the Recycle Bin (never permanent) and only for folders that
  are Unity projects; the SDK update replaces only `Assets/Plugins/SomniumSpace` and `Assets/SomniumSpace` after a
  full backup, with rollback.
- The Unity CLI is run with validated arguments (version format, 12-hex changeset), never through a shell.

## Credentials
- The app stores no credentials of its own (no account, no settings.json secrets).
- Private-registry tokens the user enters are written to `%USERPROFILE%\.upmconfig.toml`
  (`[npmAuth."<url>"]`), in plain text, because that is the file Unity's Package Manager reads them from.
  Only https registry URLs without user info are accepted; values with control characters are refused;
  other sections of the file are kept byte for byte. Secrets are never logged or shown in the UI (only URL and
  kind), and the `Authorization` header goes only to that registry (reqwest drops it on cross-origin redirects).
  See the Japanese section below and `upmauth.rs`.

## Not done / residual risks
- The SDK ZIP has no publisher checksum or signature; a compromised server could serve a bad ZIP. Extraction limits
  reduce, but do not remove, that risk.
- The installer is unsigned unless a certificate is configured (SmartScreen warns).
- The Unity CLI install may trigger a UAC prompt; the app never elevates itself.
- Git packages are fetched by Unity, not by this app.

## Reporting
Open an issue in the project repository (none exists yet; nothing has been published).

## private レジストリ認証情報
`%USERPROFILE%\.upmconfig.toml` に平文で保存（Unity 本体と共有する仕様のため）。ログ・UI・DB にはシークレットを出さない。https のみ許可。制御文字を含む値は拒否。Authorization は当該レジストリのみに送信（リダイレクトで別オリジンへは reqwest が転送しない）。

## Asset Store account check
Only on the user's click. The app runs `unity open --batchmode` on its own project under the app data folder; Unity's CLI passes its sign-in to the Editor as a command-line argument (visible to local processes while it runs, as with any CLI or Hub launch). The app never reads, passes or stores the token. Unity writes its command line, token included, into the Editor log, so that log is sent to NUL. Only a yes/no per supported asset is written.
