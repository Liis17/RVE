# Project Settings and controller presets

Open **Window → Project Settings** to edit game-wide settings. Save the relevant draft or use Revert to abandon pending changes.

## Concepts

Game identity and the start scene belong to project.rveproject. The game window title and fog quality live in bootstrap.rves. Controller presets are independent assets.

## Reference

### Project tabs

| Tab | Fields and effects |
|---|---|
| General | Game name also updates the game window title on save. Optional Developer starts the user data folder path. Choose a PNG App icon or No icon and a Start scene. Fog quality sets `FogQuality` in bootstrap.rves for [volumetric fog](../rendering/volumetric-fog.md#fogquality) |
| Tags & Layers | Add Tag and Add Layer make choices available in Inspector. An empty tag means Untagged. Default and UI are built in. Clearing a layer name retains its numeric index |
| Physics | Collision Matrix shows each named pair once. Both masks must permit the pair. Shares pending layer edits with Tags & Layers |
| Steam | Enter a positive 32-bit Steam App ID or leave blank to disable Steamworks. Save and restart Play |
| Splash | Enable Show splash screens. Skip can be All at once, One item per press or Cannot skip. Choose whether to preload the start scene and whether to show the sequence in Play with that scene open |

### Splash sequence

Drag PNG, MP4, M4V or MOV assets from Project into Splash. Reorder or remove individual entries. Adjust Size (0.01–10), X/Y Position (−1 to 1, Center resets), Rotation in degrees and Background. Choose None, Fade or Zoom for Appear and Transition. Time fields use seconds (0–60). Set still image Duration or video Mute as appropriate. Save the sequence.

### Pad Presets

Create a Pad Preset in Project or double-click a `.rvepadpreset`. Set Name, Device and Length. Edit lighting, player lights, strong and weak motors, trigger motors and left/right trigger effects according to device capabilities. Select a key and choose Linear, Step or Smooth interpolation. Set Preview time, choose a connected controller and repeats, then use **Test preset** or test one section. **Stop all** ends output. **Keep preset active after playback** holds the final frame including motors. Save writes the asset. Reload discards edits.

For a new device choose **Add device…**, connect the joystick and Refresh. Choose Joystick and Control, release controls, press Record and operate the control. Move right for X and down for Y. Clear incorrect bindings. Review the name, icon, capabilities and SDL mapping.

## Examples

### Set the game identity

1. Open **Window → Project Settings → General**. Enter Orbit Lab in **Game name**.
2. Select the starter main.rvescene as **Start scene** and click **Save**. Check these top-level project.rveproject fields.

```toml
name = "Orbit Lab"
start_scene = "/scenes/main.rvescene"
```

### Check the exported title

1. In **General**, change **Game name** to Orbit Lab Demo and click **Save**.
2. Inspect bootstrap.rves in the project root. Build a fresh player with **File → Build Player…** and check its window title.

```text
WindowTitle=Orbit Lab Demo
```

**Set a startup logo.** Import `logo.png` into Assets. In General select the main scene and Save. In Splash enable the sequence, drop the logo, center it and set Duration to 2 seconds. Enable editor playback, Save, open the start scene and press Play.

**Test a controller cue.** Stop Play, focus the editor and connect a controller with vibration. Create `Assets/hit.rvepadpreset`, select the device and set a one-second length. Set the strong motor to a low nonzero value at the start and zero at the end with Linear interpolation. Leave Keep preset active off. Test once, stop all and save.

## Pitfalls

Deleting a tag definition can leave objects carrying that tag. Changing Developer can change where the game looks for user data. Controller preview requires focus and stopped Play.

## See also

[Play](play-mode.md) · [Preferences](preferences.md)
