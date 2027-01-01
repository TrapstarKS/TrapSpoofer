<p align="center">
  <img src="./src-tauri/icons/128x128.png" width="128" height="128" alt="TrapSpoofer">
</p>

<h1 align="center">TrapSpoofer</h1>

<p align="center">
  Desktop tool for spoofing (re-uploading and replacing) Roblox assets.
  <br>
  Scan, preview, re-upload and swap animations, sounds, images and meshes across an entire place — no instance-by-instance editing.
</p>

<p align="center">
  <kbd>Animations</kbd>&nbsp;&nbsp;
  <kbd>Sounds</kbd>&nbsp;&nbsp;
  <kbd>Images</kbd>&nbsp;&nbsp;
  <kbd>Meshes</kbd>&nbsp;&nbsp;
  <kbd>.rbxl / .rbxm files</kbd>&nbsp;&nbsp;
  <kbd>MCP (AI)</kbd>
</p>

<p align="center">
  <sub>Tauri 2 · Rust · React 19 · Luau</sub>
</p>

<p align="center">
  <a href="https://gitlab.com/NotTrap/TrapSpoofer/-/releases/permalink/latest"><strong>Download</strong></a>
  ·
  <a href="https://gitlab.com/NotTrap/TrapSpoofer/-/issues/new">Report a bug</a>
</p>

<br>

---

> **Disclaimer.** TrapSpoofer is a tool for working with Roblox assets. Only use it with content you have the right to use. You are responsible for complying with the Roblox Terms of Use and third-party rights.

TrapSpoofer is a heavily reworked fork of [ISpooferMotion V2](https://github.com/ISpooferMotion/ISpooferMotion-V2), focused on three things: a **simple, guided interface**, a **file mode** that works without Studio open, and **AI integration through MCP**.

---

## What it does

The app connects to Roblox Studio through a companion Luau plugin. Choose the target window in the Studio status menu, including when several windows have the same Place ID. Scans, progress and replacements stay attached to that window. The plugin works in the background; its panel opens only when you click its toolbar button.

<table>
  <tr>
    <td width="25%" valign="top">
      <strong>Guided flow</strong><br><br>
      <sub>One clear path: Source → Review → Upload → Apply. No hidden menus.</sub>
    </td>
    <td width="25%" valign="top">
      <strong>File mode</strong><br><br>
      <sub>Open a <code>.rbxl</code>/<code>.rbxlx</code>/<code>.rbxm</code>/<code>.rbxmx</code>, spoof it and save a new copy — Studio doesn't need to be open.</sub>
    </td>
    <td width="25%" valign="top">
      <strong>MCP server</strong><br><br>
      <sub>Let AI assistants (Claude Code, Claude Desktop, Cursor) scan, spoof and apply for you.</sub>
    </td>
    <td width="25%" valign="top">
      <strong>Accounts &amp; groups</strong><br><br>
      <sub>Manage multiple Roblox accounts and Open Cloud keys, with credentials stored by the operating system.</sub>
    </td>
  </tr>
</table>

Also included: ownership detection (skips assets you already own), pause / resume / retry of failed uploads, spoof history, auto-updates, English and Portuguese (BR) UI, and zero telemetry.

**Keyboard and search (3.8.0).** `Ctrl/⌘+K` opens a command palette with fuzzy search over pages, actions, accounts and settings. `Ctrl/⌘+/` lists every shortcut: `Ctrl/⌘+1`–`6` switch pages, `Ctrl/⌘+,` opens Settings, `Ctrl/⌘+B` toggles the sidebar and `` Ctrl/⌘+` `` the debug console. In the spoof flow, `Alt+←/→` moves between steps, `Ctrl/⌘+Enter` runs the step's main action, `Ctrl/⌘+.` cancels a running job, `/` jumps to the search box and `Ctrl/⌘+A` selects the visible rows.

The Source step keeps the last opened files. Review has search, sorting and quick filters (selected, not owned, owned, used in scripts). A running job shows assets per minute and the remaining time, and a finished run exports its ID mapping as text, JSON, CSV or a Luau table. History has search, sorting and a CSV report per job; the debug console has search, pause and export.

**Speed (3.8.0).** Release builds are now compiled with full optimisation, and scanning a place file, planning replacements and writing the spoofed copy were reworked to scale with the size of the place. On a synthetic 88,000-instance place with 24,000 replacements, scanning dropped from 2.8 s to 0.5 s and planning plus writing from 77 s to 0.2 s. Upload speed still depends on Roblox request limits, which are unchanged.

---

## Install

Grab the latest version from the [releases page](https://gitlab.com/NotTrap/TrapSpoofer/-/releases/permalink/latest).

| Platform              | Package                           |
| --------------------- | --------------------------------- |
| Windows               | `TrapSpoofer_x.x.x_x64-setup.exe` |
| macOS (Apple Silicon) | `TrapSpoofer_x.x.x_aarch64.dmg`   |

The Roblox Studio plugin (`TrapSpoofer.rbxmx`) ships with every release. The app installs and keeps it in sync in your local Studio plugin folders automatically when it starts.

> [!NOTE]
> Windows Defender and other antivirus software may flag unsigned builds. TrapSpoofer has no commercial code-signing certificate. You can verify it by building from source.

---

## Quick start

1. **Accounts** — the app can automatically import the accounts signed in to Roblox Studio on this computer. Each session is validated before it becomes a profile. Uploads can use this session, including for a selected group where the account has asset creation permission. An Open Cloud API key remains optional; when provided, the app uses that key for supported uploads.
2. **Source** — select a connected Studio window and scan it, open a `.rbxl`/`.rbxm` file, or paste IDs.
3. **Review** — pick the assets to spoof (assets you already own are flagged).
4. **Upload** — hit _Start spoof_. Each asset is downloaded and re-uploaded.
5. **Apply** — the new IDs are pushed into Studio (or into a new file, in file mode). Save your place.

**Studio accounts:** Accounts → Import Studio accounts checks Studio's saved sessions, imports valid accounts without duplicates, and signs in with the current Studio account when no valid profile is already selected. To repeat this every time the app opens, turn on the automatic import in Settings → App behavior; it is off by default. An existing profile and its upload group stay selected. Import again after adding or reconnecting an account in Studio. Expired or rejected sessions are skipped, and cookies are saved in the system credential store rather than displayed in the interface. On macOS they share one Keychain item, so the system asks for permission at most once after an update. Manual cookie entry remains available.

Asset owners are cached on disk for seven days, up to 50,000 entries. Successful uploads immediately add the new asset's creator to the cache. Repeated runs reuse that information, while failed owner lookups remain eligible for retry. Clear it through the existing cache controls in Settings.

**Optional API keys:** Personal and group uploads can use the validated Roblox session. In Accounts or the Send step, **Use Roblox session, even with saved keys** keeps the profile's keys saved while excluding them from uploads. With this option off, a group upload uses the saved group key, then the personal key if there is no group key, then the session if neither key is available. Personal uploads never use the group key. The authentication notice shows the exact method selected and the required creator permissions. A rejected key can be replaced, cleared, or left saved while using session mode.

**Upload speed.** The running panel shows confirmed uploads per second since the job started, including pauses and processing time. It excludes cache hits, skipped items, downloads, permission-only work and failed results. The app logs the create quota when Roblox returns it. A quota without an explicit time window is shown without a requests-per-second estimate.

**Automatic session pacing.** The first upload supplies the initial feedback. No extra test assets are created. The running panel distinguishes the target in POSTs per second from confirmed uploads per second. For an explicit short window, the scheduler aims for 99% of the most restrictive reported rate. The app-wide creation limit still applies to every attempt, including retries. The default is 100 attempts per rolling minute, configurable up to 120. A short burst can exceed that average and then pause. It also accounts for remaining capacity, resets, concurrent requests and retries. A long usage quota is enforced as a count. Recent pacing information stays in memory for five idle minutes per signed-in account. Credentials and receipts are never stored in this cache.

When the service omits the window length, the app shows an estimate, starts conservatively and increases its target only after sustained successful uploads. An HTTP 429 pauses the queue and reduces the target before a gradual recovery. [Roblox may apply additional limits](https://create.roblox.com/docs/cloud/reference/rate-limits), so throttling remains possible. Existing concurrency settings still cap simultaneous transfers.

**Session measurements.** Choose **Use Roblox session, even with saved keys** and publish an ordinary batch of your own assets. Expand the job in **History** to see the number of create attempts, accepted receipts, confirmed IDs, HTTP 429 responses and quotas reported by Roblox. Confirmations are counted when a new POST returns a valid asset ID or its operation completes. Cache hits, previously accepted operations, status checks and permission grants do not count. The upload average uses the time from the first POST to the last upload response or confirmation, so it can differ from the whole-job rate. The peak counts confirmations in a sliding second. The best rolling minute appears only after 60 seconds of upload observations. Neither measurement establishes the server's maximum.

**Upload limits** opens a separate local text file for the job. Each create response, including retries, contributes one JSON line with only `auth` (`session` or `key`), `status`, `limit`, `remaining` and `reset`. Unavailable values are null. A numeric limit with an explicit `w` window can be converted to average requests per second. The reset countdown alone does not specify the window length. The session queue accounts for outstanding uploads against the remaining allowance and waits for a reset when necessary. A cache-only job produces no response file. Older history entries keep their original authentication information, if any. The normal 30-day log cleanup applies. Share only the separate upload limits file when troubleshooting quotas.

The [Roblox Assets API](https://create.roblox.com/docs/cloud/reference/features/assets.md) lists 120 create requests per minute (2/s on average) and 300 operation checks per minute (5/s) per Open Cloud key owner and per IP. [Keys with the same owner share a quota](https://create.roblox.com/docs/cloud/reference/rate-limits). Three checks per asset would limit sustained throughput to about 1.67 assets/s before retries. Short batches can finish faster. The session route has no published equivalent in that reference.

The app budgets creates and operation checks separately across jobs. Uploads through either authentication method respect server cooldowns. Local publishing prepares up to four files at a time. Once a file has an operation receipt, processing can continue without holding a creation slot. After a conflict, connection loss or server error, check Creator Hub before manually resubmitting an uncertain upload.

**Native animation clips:** Settings → Upload behavior lets you update the Animation ID normally, replace the Animation with its editable KeyframeSequence/CurveAnimation, or add that native clip as its parent while retaining the Animation. The Studio plugin downloads the original clip through AnimationClipProvider, preserves its keyframes/curves and playback metadata, and leaves the original instance intact if loading fails. The clip format is preserved, not converted. Normal ID replacement is the default. Game code that expects an Animation at the original path must be adapted when using either native clip mode. File mode continues to update IDs only.

**Updates:** Settings → General → Updates controls automatic checking and downloading. The app checks on startup and every six hours, with retries after failures. A downloaded update waits for you to choose **Install and restart**; installation is blocked while scans, uploads or replacements are active. Update the bundled plugin and reopen Studio when moving to a release with the new window-selection protocol.

**Open with the computer:** Settings → App behavior starts TrapSpoofer when you log in on Windows or macOS, straight in the tray with no window, so the Studio bridge and MCP server are ready. Click the tray icon (or the Dock icon on macOS) to open the window; the tray menu also has Open and Quit. Launching the app again brings the running window back instead of starting a second copy. The switch reads the system setting, so turning it off in Windows Task Manager shows here too.

---

## AI integration (MCP)

TrapSpoofer runs a local [MCP](https://modelcontextprotocol.io) server so an AI assistant can drive the app: `get_status`, `scan_studio`, `scan_file`, `list_assets`, `spoof_assets`, `get_job`, `push_to_studio`, `replace_ids`, `write_spoofed_file`, and more. The **AI / MCP** tab in the app shows the URL, status and copy-ready config snippets.

- **Claude Code:** `claude mcp add --transport http trapspoofer http://127.0.0.1:14380/mcp`
- **Claude Desktop / Cursor (stdio):**
  ```json
  {
    "mcpServers": {
      "trapspoofer": { "command": "C:/path/to/TrapSpoofer.exe", "args": ["--mcp"] }
    }
  }
  ```

The server only accepts local connections and can be turned off in Settings.

**Switching accounts.** `list_profiles` lists each saved profile with its id, name, `@username`, `active`, `session` (`ok`, `expired`, `missing` or `unchecked`), upload method and groups (`refreshGroups:true` refetches groups from Roblox). `select_profile({"profile":"@username","groupId":"Group name"})` switches the profile used by the app; `profile` accepts an id, display name or `@username`, and `groupId` accepts a group id or exact name checked against that profile's groups (omit it for the user account). It validates the session and returns `warnings` when the profile cannot upload. To add an account, sign in to it in Roblox Studio and call `import_studio_accounts({"activateCurrent":true})`; sessions are validated and never returned. `publish_assets` and `publish_folder` also accept `profile`/`groupId` for a single call: another profile uploads to its user account unless `groupId` is given. `spoof_assets` and `grant_permissions` always use the selected profile.

### Transporte Roblox → Blender (3.5.0)

`download_assets` baixa os arquivos originais sem publicá-los. `export_scene_bundle` captura hierarquia, transforms, materiais e referências de uma sessão explícita do Studio, com manifesto JSON e relatório de pendências. Atualize o plugin antes de exportar. A versão 3.5.0 fornece os arquivos de transporte; não inclui importador para Blender.

Consulte o [contrato e os exemplos em português](docs/roblox-blender-transport.md), incluindo cache, cancelamento, unidades, nomes duplicados e limitações de CSG/Terrain.

---

## Development

### Requirements

| Requirement   | Version        |
| ------------- | -------------- |
| Rust          | Current stable |
| Bun           | 1.x or newer   |
| Node.js       | 20 or newer    |
| Tauri         | 2.x            |
| Roblox Studio | Current        |

On Linux, Tauri also needs: `libwebkit2gtk-4.1-dev`, `libssl-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`.

### Run

```bash
git clone https://gitlab.com/NotTrap/TrapSpoofer.git
cd TrapSpoofer

bun install
bun run tauri:dev
```

Development runs keep their own application data under `com.trapstar.trapspoofer.dev`.
The job history survives restarts. To reset development data explicitly, run
`bun scripts/clear-dev-state.mjs` from the repository root.

<details>
<summary><strong>Useful commands</strong></summary>

<br>

| Command                | Description                                  |
| ---------------------- | -------------------------------------------- |
| `bun run tauri:dev`    | Start the desktop app in development mode    |
| `bun run check`        | Run the full validation suite                |
| `bun run build:plugin` | Build the Studio plugin into `dist-plugin/`  |
| `bun run format`       | Format TypeScript, Rust and Luau             |
| `bun run test`         | Run the frontend tests (Vitest)              |
| `bun run rust:test`    | Run the Rust tests                           |
| `bun run bump [patch]` | Bump the version everywhere before a release |

### Measuring upload throughput

Run `cargo test --manifest-path src-tauri/Cargo.toml --lib local_upload_throughput -- --ignored --nocapture` on a machine with the native build prerequisites. The benchmark runs the local publishing queue, file staging and SQLite receipt cache against a loopback server. For each concurrency setting (1, 2 and 4), it reports the median of three batches of 32 synthetic 64 KiB files. The server waits 40 ms per POST and responds with a unique ID and approval. This measures the local pipeline. To measure sustained Roblox throughput, use ordinary authorized jobs over multiple minute windows with similar file sizes, authentication and types.

</details>

### Releasing

Run `bun run bump` and `bun run check`, commit the version changes and tag the commit with the matching `vX.Y.Z` tag. Push `main` and the tag to GitLab. The tag starts the Windows x64 and macOS Apple Silicon builds. Once both succeed, CI publishes the installers, Studio plugin and signed updater artifacts and refreshes `latest.json`. Run `node --test scripts/updater-manifest.node.mjs` to validate the manifest generator.

To publish directly from the protected default branch, start a GitLab API pipeline on that branch with the full reviewed commit SHA as the `release_sha` input. The build uses the same jobs and signing configuration. The publish job verifies the branch has not moved and the version is untagged, then creates the release and its tag at that SHA. Ordinary branch pushes do not publish.

---

## Project layout

```text
TrapSpoofer/
├── src/            React/TypeScript UI (services/, stores/, mcp/, components/)
├── src-tauri/      Rust/Tauri backend, Studio bridge and MCP server
├── plugin/         Roblox Studio Luau plugin
├── scripts/        Build and release scripts
└── .github/        CI and templates
```

---

## Credits & license

Based on **ISpooferMotion V2** by IncredibroXP. TrapSpoofer is licensed under the **GNU General Public License v3.0 or later** — see [`LICENSE`](LICENSE).

### MCP settings, local publishing and permissions

`get_settings` and `update_settings` use the interface's persistent configuration. A patch only changes supplied fields. `grantPermissions.subjectType` is `Universe`, `Group` or `User`; all Roblox IDs are strings. A `Universe` ID is used as supplied.

```json
{
  "grantPermissions": { "enabled": true, "subjectType": "Group", "ids": ["764544807"] },
  "skipOwned": true,
  "keepNameAndDescription": true,
  "animationMode": "animation",
  "publishRateLimit": { "concurrency": 8, "requestsPerMinute": 100 }
}
```

Pass that object to `update_settings`. `spoof_assets` accepts `grantPermissions`, `skipOwned` and `keepNameAndDescription` as temporary overrides. Animation modes are `animation`, `clip_replace`, `clip_parent` and `clip_parent_id`. `retry_failed({"jobId":"<job UUID>"})` exposes recovery through the same job pipeline.

Use `get_status` to compare the active upload destination with each connected Studio's place and owner. `scan_studio` returns `localReferences`, including `rbxasset://` property values and quoted URIs in scripts, their disk paths when found, and instance/property usages. Select a window with `studioSessionId` when needed.

`publishRateLimit` applies to the entire app, including retries, jobs and profiles. It allows 1–32 simultaneous creation requests and 1–120 attempts per rolling minute. The defaults are 8 and 100. A settings change preserves recent requests and cooldowns. Publishing uses the selected creator throughout the job. Processing and moderation run independently of creation, each with up to eight simultaneous requests. The [Roblox OpenAPI specification](https://create.roblox.com/docs/cloud/openapi.json) lists per-IP limits of 120 creates, 300 operation checks and 600 asset metadata reads per minute. Session uploads share the same creation budget. Lower limits in [Roblox response headers](https://create.roblox.com/docs/cloud/reference/rate-limits) also apply.

HTTP 429 reduces concurrency for the affected endpoint and pauses requests for `Retry-After`, or uses exponential backoff with jitter when the header is missing. A timeout with an operation receipt resumes polling. If a POST times out without a receipt, check Creator Hub. The app keeps that hash marked uncertain to prevent an accidental duplicate.

Here is a `publish_assets` request for an image and a mesh.

```json
{
  "files": [
    { "path": "/absolute/texture.png", "name": "Example texture" },
    { "path": "/absolute/body.mesh", "type": "Mesh" }
  ],
  "profile": "<saved profile ID, name or @username>",
  "groupId": "764544807",
  "grantPermissions": { "enabled": true, "subjectType": "Group", "ids": ["764544807"] },
  "studioPathMap": { "/absolute/texture.png": "rbxasset://textures/example.png" },
  "pushToStudio": true
}
```

Types are inferred from extensions: PNG/JPG/BMP/TGA, OGG/MP3/WAV/FLAC, FBX/OBJ/glTF/GLB, Roblox `.mesh` v2–7 and animation `.rbxm`/`.rbxmx`. A top-level `assetType` (`Image`, `Audio`, `Mesh` or `Animation`) applies to every file without its own `type`; a mismatched file fails individually instead of being uploaded as another type. Roblox mesh and OBJ files are converted to static GLB geometry; materials, rigging and facial animation are not preserved by this conversion. Mesh uploads create a **Model**. The `assetId` identifies the Model and a single `meshId` identifies geometry used by the game. Local files are limited to 20 MiB; a folder job accepts up to 1,000 supported files.

`publish_folder` accepts the same options with `dir`, `recursive` (default `false`) and optional relative `glob` (for example `**/*.png`) in place of `files`. With `assetType`, only files of that type are listed. Symlinks are skipped. glTF's local buffers and images are bundled with path traversal checks.

A multi-node GLB creates one Model. Its `get_job` result includes `meshes` in source scene order, for example `[{"name":"Body","meshId":"101","textureId":"201"},{"name":"Roof","meshId":"102","textureId":null}]`. Give each mesh node a unique name so that the importer can reorder parts without losing their identities. An ambiguous match returns an error with the accepted Model ID. Multi-node files have no single geometry ID or automatic path replacement. Permissions apply to each distinct mesh ID.

To publish several Roblox `.mesh` files per Model, pass `bundleMeshes` to either publish tool. An empty object uses the defaults shown in this `publish_folder` example.

```json
{
  "dir": "/absolute/meshes",
  "recursive": true,
  "glob": "**/*.mesh",
  "bundleMeshes": { "maxMeshes": 25, "maxMB": 18 }
}
```

Only uncached `.mesh` files are grouped. The limits are 1–1,000 meshes and 1–20 MiB per bundle. A single file that exceeds the bundle target can still publish individually within the 20 MiB upload limit. Each file retains its SHA-256 cache entry, axis correction, geometry ID and path mapping. Identical inputs share an upload. The dry run counts uncached files before grouping. Only confirmed technical import failures trigger halving a bundle. Moderation rejection stops that bundle, reports its files and excludes it from `retry_failed`. A failure resolving IDs or granting permissions keeps the Model receipt for recovery.

Run `cargo test --manifest-path src-tauri/Cargo.toml --lib benchmark_sustained_publish_files_per_minute -- --ignored --nocapture` to compare serial and parallel scheduling over 60 seconds. The loopback servers simulate one account with empty caches and delays of 100 ms for upload, 700 ms for processing and 300 ms for moderation.

Animations are published from local clip files, without Studio placement or `studioPathMap`:

```json
{
  "dir": "/absolute/build/idles",
  "glob": "*_Idle_R15.rbxm",
  "assetType": "Animation",
  "grantPermissions": { "enabled": true, "subjectType": "Group", "ids": ["764544807"] },
  "dry_run": true
}
```

A clip file contains exactly one root `KeyframeSequence` (with at least one `Keyframe`) or `CurveAnimation` (with at least one curve). Binary `.rbxm` files are uploaded byte-for-byte, so `Loop`, `Priority`, keyframes, poses and markers stay as exported. XML `.rbxmx` files are re-encoded as binary and decoded again; the upload stops if Loop, Priority, keyframes or the instance count would change. Files whose root is a Model, Folder or several instances fail with a clear reason. Without `assetType`, `publish_folder` includes `.rbxm`/`.rbxmx` files only when their contents are animation clips, so folders of other Roblox models keep their earlier behavior. The asset name is `name`, otherwise the file name; the creator is the active profile's group unless `groupId` or `profile` says otherwise (another `profile` uploads to its user account unless `groupId` is given).

Dry runs and results include `animation: {className, clipName, loop, priority, keyframes, curves, durationSeconds, sourceFormat, convertedToBinary}`, and dry runs add `byType` and `errors` counts. Each published file reports `path`, `assetId`, `assetType: "Animation"`, `moderation` and `permission.status`; `recheck_moderation` and `retry_failed` handle animations like other uploads.

`get_job({"jobId":"<returned UUID>","waitSeconds":30})` reports per-asset `imageId`/`meshId`, `cacheHit`, moderation (`approved`, `pending`, `rejected`), permission (`granted`, `failed` with reason, `not_requested`) and `pathMappings` (`absolute path -> rbxassetid://ID`). Moderation has a bounded wait and may remain pending. Upload receipts and IDs are cached durably by SHA-256 and profile/group; retries resume an accepted operation or reuse its asset rather than uploading a second copy. Files whose permissions failed keep their cached upload for recovery.

Job responses contain only that job's assets. `status` is `queued`, `running`, `finished` or `failed`; `done` describes job completion, independently of pending Roblox moderation. The effective `waitSeconds` is capped at 600 seconds; `waitUntilDone:true` waits up to one hour. On timeout the response contains partial results and `done:false`; call again with the same `jobId`. `includeMappings:true` adds only the job's ID mappings. `summary:true` returns job state, counts and failures without asset payloads. `get_history` accepts `jobId`, `limit` and `summary`; full asset details are available through `get_job`, rather than repeated in history.

Each successfully published single mesh includes `bounds: {min,max,center,size}` with `{x,y,z}` vectors in Roblox studs, measured from the returned `meshId`, plus an `axisConversion` description. OBJ has no declared axes: XYZ is preserved as Y-up, without guessing a Blender export convention. FBX reports its declared axes and importer policy. `sourceBounds` describes the decoded source pose when available. `normalizeCenter:true` on `publish_assets` or `publish_folder` centers vertex geometry before upload and uses a separate cache entry. Normalizing FBX/glTF/GLB converts the default pose to static geometry and reports lost material/rigging/animation information in `warnings`; unsupported compressed geometry is rejected before a normalized upload. Default passthrough uploads remain supported. If Roblox has not made mesh bounds available yet, the result retains its uploaded IDs and a `meshMetadataError`; retrying reuses the upload.

#### Replacing meshes that face backwards

From 3.8.1, `publish_assets` and `publish_folder` rotate positions and normals 180° around Y when converting original Roblox `.mesh` v4.00 and v4.01 files to GLB. Other versions keep their previous orientation. This applies with or without `normalizeCenter`.

1. Use `download_assets` to obtain the originals if needed. Run `publish_folder` with `dry_run: true` and check `byMeshVersion`, each file's `meshVersion`, `axisConversion` and warnings. The same counts are available from `get_job` with `summary: true`.
2. Republish the affected **original** files. Earlier v4 upload receipts are ignored automatically. Leave `pushToStudio` off until the render is verified.
3. In Studio Edit mode, set `ORIGINAL_ID` and `PUBLISHED_ID` in [the comparison script](plugin/tests/mesh_orientation.luau) to the original geometry ID and the new `meshId` from `get_job`. Paste the script into the Command Bar. Compare the front views of an asymmetric v4 accessory and repeat with a v2 or v3 control. The preview closes after two minutes. Neither decoded Draco coordinates nor bounding boxes establish which way a mesh faces in Studio.
4. Apply the verified geometry IDs to the original poses. Remove any manual rotation workaround before applying the corrected mesh.

`apply_mesh_to_studio` applies a published mesh without a scan:

```json
{ "meshId": "123456789", "instancePath": "Workspace.MyModel.Body" }
```

For a Model path, also supply `meshPartName` to create a child at the Model's pivot. Existing MeshParts retain their identity, CFrame, Size, Color, Material, MaterialVariant, CanCollide, CastShadow and children, including Attachments, lights and particle emitters. `preserveSize:false` uses the loaded mesh dimensions; newly created parts also use those dimensions. `studioSessionId` selects a connected window. Update the bundled plugin first; it starts silently only in the Edit DataModel and does not connect in Play or Run. Save the place after applying.

Lightweight queries return only the requested assets:

- `lookup_ids({"ids":["123456789"]})` reads local original/uploaded IDs, type and moderation.
- `check_access({"assetIds":["123456789"],"universeId":"987654321"})` checks Use access; supply either `universeId` or `groupId`. `permissionGranted` reports explicit grants; `canUse:true` confirms a grant or matching asset ownership. Unconfirmed access returns `canUse:null`, with a reason.
- `recheck_moderation({"assetIds":["123456789"]})` queries only tracked pending uploads, updates local results and history, and never uploads or grants permissions.

With `pushToStudio`, the existing plugin replaces matching local image/texture/clothing/mesh references, including MeshPart and SpecialMesh, and reports replacement errors through `get_job`. Paths from the last Studio scan are inferred; `studioPathMap` supplies explicit mappings. Save the place after applying replacements.

For assets uploaded earlier, use `grant_permissions`:

```json
{ "assetIds": ["123456789"], "subjectType": "Group", "ids": ["764544807"] }
```

It returns a job ID; `get_job` includes the result for each asset. `get_permissions({"assetIds":["123456789"]})` reads existing recipients. Roblox enforces the signed-in profile's rights and API-key scopes. Failed files/permissions do not discard successful items.

Set `dry_run:true` on `spoof_assets`, `publish_assets`, `publish_folder` or `grant_permissions` to inspect counts, types, destination, cache hits and quota estimates without uploading, granting permissions or changing Studio. `list_profiles` exposes `hasCookie`/`hasApiKey` booleans; MCP responses and activity summaries remove credentials.
