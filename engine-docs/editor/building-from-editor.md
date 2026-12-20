# Build a player

Export a standalone game with optional dedicated server from the File menu.

## Reference

1. Stop Play. Save the scene, UI documents and project settings. Check the Start scene.
2. Choose **File → Build Player…** or **Build Player with Server…**. The second includes the dedicated server executable. Configure networking in the game before using the server.
3. In Build Settings check Platform. Windows exports Windows and macOS exports macOS. Choose **Release** for distribution or **Debug** for a standalone game with an in-game console.
4. Browse to an absolute Parent folder. Build output is the parent plus the project ID. Choose a destination that does not exist. Wait for any current scripts build.
5. Click **Build**. Follow preparation, scripts, runtime, assets and packaging. Check Console for the completed path or errors. Test the exported game with its accompanying files.

## Examples

**Standalone release.** Open the starter project, save its main scene and choose Build Player. Select Release and browse to a fresh exports parent. Check the displayed child path, build and launch the resulting game. Verify the start scene and camera.

**Debug a multiplayer package.** Open a network-enabled project. Choose Build Player with Server and Debug. Select a different parent from the release build. Build, check that the player and server are both present and run the server before connecting a client.

## Pitfalls

In the unsaved changes prompt, Save includes the changes, Discard builds from the last save while keeping edits open, and Cancel abandons the request. Debug requires the SDK debug player template and, for a server export, the debug server template. Missing templates disable Debug. A successful Play session does not check the exported package.

## See also

[Project Settings](project-settings.md) · [Play](play-mode.md)
