# Build a player

Export a standalone game with optional dedicated server from the File menu.

## Concepts

Build Settings chooses a parent folder. The command line takes the final output folder including the project ID. Assume a game named Orbit in Orbit/ with ID orbit. Run the commands from its parent instead of repeating an export into an occupied destination.

## Reference

### Build Settings

1. Stop Play. Save the scene, UI documents and project settings. Check the Start scene.
2. Choose **File → Build Player…** or **Build Player with Server…**. The second includes the dedicated server executable. Configure networking in the game before using the server.
3. In Build Settings check Platform. Windows exports Windows and macOS exports macOS. Choose **Release** for distribution or **Debug** for a standalone game with an in-game console.
4. Browse to an absolute Parent folder. Build output is the parent plus the project ID. Choose a destination that does not exist. Wait for any current scripts build.
5. Click **Build**. Follow preparation, scripts, runtime, assets and packaging. Check Console for the completed path or errors. Test the exported game with its accompanying files.

## Examples

### Export a release

1. Save main.rvescene and choose **File → Build Player…**. Select **Release** and browse to exports as **Parent folder**.
2. Check that exports/orbit is free. Click **Build** and inspect **Console**. The equivalent command follows.

```sh
rve-build build Orbit --output exports/orbit
```

### Include a debug server

1. Choose **File → Build Player with Server…** and select **Debug**. Choose debug as **Parent folder**.
2. Click **Build**. Check for the dedicated server alongside the game. The equivalent command follows.

```sh
rve-build build Orbit --output debug/orbit --debug --with-server
```

### Check the exported files

For the Windows debug example, look for these files among the package contents. Keep the other generated files alongside them.

```text
debug/orbit/Orbit.exe
debug/orbit/rve-server.exe
debug/orbit/Engine/bootstrap.rves
debug/orbit/Assets/base.rvepak
```

## Pitfalls

In the unsaved changes prompt, Save includes the changes, Discard builds from the last save while keeping edits open, and Cancel abandons the request. Debug requires the SDK debug player template and, for a server export, the debug server template. Missing templates disable Debug. A successful Play session does not check the exported package.

## See also

[Project Settings](project-settings.md) · [Play](play-mode.md)
