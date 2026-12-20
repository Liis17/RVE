# Play, logs and profiling

Use Play for an interactive test. The Process toggle chooses between embedded Game playback and a separate player window.

## Concepts

Play uses the current scene including unsaved scene edits. With no scene or a prefab open, the project start scene is used. Stop returns to editing. Runtime object changes belong to the test session.

## Reference

- **Process off** (default). Press Play and focus Game. Use Escape to release a captured cursor. Pause toggles simulation and Stop ends the session. Game quit requests end Play.
- **Process on**. Keep the matching SDK player installed. Press Play to start a separate player. The editor saves dirty terrain before launch and uses temporary snapshots for scene edits and pending prefab registrations. Watch the toolbar for loading, running, stopping, forced termination or exit. Check Console for launch errors, player messages and final status. Stop requests shutdown. A nonresponsive player can be terminated. Embedded Pause, live world queries and editor console commands are unavailable for that process.
- **Network**. Choose Offline for a standalone test. For a network-enabled project, Host uses the project port when blank or an override from 1 to 65535. Client accepts an address and port such as `127.0.0.1:7777`, the host's 64-hex-digit fingerprint and an optional password. **Insecure: no pin** disables fingerprint verification.
- **Console**. Toggle with backquote, filter diagnostics, select text, Copy Logs or Clear. In embedded Play enter a command and press Enter.
- **Profiler**. Compare renderer measurements, Scene and Game GPU timings and the embedded Play step. A separate player's simulation is outside the editor's embedded measurements.

## Examples

**Check a script.** Open the starter main scene, leave Process off and choose Offline. Press Play, observe the camera, pause, resume and run `help` in Console. Compare Game and Scene in Profiler, then Stop.

**Test a connection.** In a networking-enabled project choose Host on port 7777 and start Play. Copy the fingerprint from the host Console. In a second editor with a compatible project select Client, enter `127.0.0.1:7777` and the copied fingerprint, then start Play. Check both logs and stop the client before the host.

## Pitfalls

A failed scripts build or invalid network settings can prevent startup. Check Console before retrying. Save the intended start scene before exporting.

## See also

[Build a player](building-from-editor.md) · [Shortcuts](shortcuts.md)
