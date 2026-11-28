
## P-APPEARANCE

`set_appearance_override(Option<WindowAppearance>)` gives the app its own
Light or Dark appearance (Powermove's Settings › Appearance), as an app's
`NSAppearance` does on macOS. `system_appearance()` answers the override
while one is set, and each window hears the change through the same
`WM_SETTINGCHANGE` ("ImmersiveColorSet") path as the system theme's, so its
DWM dark mode and `appearance_changed` callback follow.

## P-CHILD (Windows)

`WindowOptions::parent` names the owner of a Dialog window on Windows, as
it does the parent of a child window on macOS: an app's sheet belongs to
the editor that asked (disabled while it shows), not to whichever window
happens to be active. Without a parent, the active window owns it as before.
