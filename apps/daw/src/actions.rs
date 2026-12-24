//! Global GPUI actions, cross-platform keybindings, and native OS application menu.

use daw_core::APP_NAME;
use gpui_kit::*;

actions!(
    daw,
    [
        NewProject,
        OpenProject,
        SaveProject,
        SaveProjectAs,
        OpenSettings,
        ToggleCommandPalette,
        ToggleBrowser,
        SearchBrowser,
        RequestQuit,
        Undo,
        Redo,
        CopySelection,
        PasteSelection,
        PasteWithoutAutomation,
        DuplicateSelection,
        DeleteSelection,
        SplitClip,
        JoinClips,
        RenameTrack,
        TogglePlay,
        ContinuePlay,
        PlaySelection,
        PlayFromInsertMarker,
        StopTransport,
        ToggleRecord,
        ToggleLoop,
        ToggleFollow,
        StopAndRewind,
        ToggleSnapToGrid,
        NarrowGrid,
        WidenGrid,
        OptimizeTrackHeights,
        ToggleCollapseAllTracks,
    ]
);

/// Register global keybindings and install the native application menu bar.
pub fn setup_menus_and_keybindings(cx: &mut App) {
    #[cfg(target_os = "macos")]
    let bindings = vec![
        KeyBinding::new("cmd-n", NewProject, None),
        KeyBinding::new("cmd-o", OpenProject, None),
        KeyBinding::new("cmd-s", SaveProject, None),
        KeyBinding::new("cmd-shift-s", SaveProjectAs, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-p", ToggleCommandPalette, None),
        KeyBinding::new("cmd-alt-b", ToggleBrowser, None),
        KeyBinding::new("cmd-f", SearchBrowser, None),
        KeyBinding::new("cmd-q", RequestQuit, None),
        KeyBinding::new("cmd-z", Undo, Some("!Input")),
        KeyBinding::new("cmd-shift-z", Redo, Some("!Input")),
        KeyBinding::new("cmd-c", CopySelection, Some("!Input")),
        KeyBinding::new("cmd-v", PasteSelection, Some("!Input")),
        KeyBinding::new("cmd-shift-v", PasteWithoutAutomation, Some("!Input")),
        KeyBinding::new("cmd-d", DuplicateSelection, Some("!Input")),
        KeyBinding::new("cmd-e", SplitClip, Some("!Input")),
        KeyBinding::new("cmd-j", JoinClips, Some("!Input")),
        KeyBinding::new("cmd-r", RenameTrack, Some("!Input")),
        KeyBinding::new("backspace", DeleteSelection, Some("!Input")),
        KeyBinding::new("delete", DeleteSelection, Some("!Input")),
        KeyBinding::new("space", TogglePlay, Some("!Input")),
        KeyBinding::new("shift-space", ContinuePlay, Some("!Input")),
        KeyBinding::new("alt-space", PlaySelection, Some("!Input")),
        KeyBinding::new("home", StopAndRewind, Some("!Input")),
        KeyBinding::new("f9", ToggleRecord, Some("!Input")),
        KeyBinding::new("cmd-l", ToggleLoop, Some("!Input")),
        KeyBinding::new("alt-shift-f", ToggleFollow, Some("!Input")),
        KeyBinding::new("h", OptimizeTrackHeights, Some("!Input")),
        KeyBinding::new("alt-u", ToggleCollapseAllTracks, Some("!Input")),
    ];

    #[cfg(not(target_os = "macos"))]
    let bindings = vec![
        KeyBinding::new("ctrl-n", NewProject, None),
        KeyBinding::new("ctrl-o", OpenProject, None),
        KeyBinding::new("ctrl-s", SaveProject, None),
        KeyBinding::new("ctrl-shift-s", SaveProjectAs, None),
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("ctrl-p", ToggleCommandPalette, None),
        KeyBinding::new("ctrl-alt-b", ToggleBrowser, None),
        KeyBinding::new("ctrl-f", SearchBrowser, None),
        KeyBinding::new("ctrl-q", RequestQuit, None),
        KeyBinding::new("ctrl-z", Undo, Some("!Input")),
        KeyBinding::new("ctrl-y", Redo, Some("!Input")),
        KeyBinding::new("ctrl-shift-z", Redo, Some("!Input")),
        KeyBinding::new("ctrl-c", CopySelection, Some("!Input")),
        KeyBinding::new("ctrl-v", PasteSelection, Some("!Input")),
        KeyBinding::new("ctrl-shift-v", PasteWithoutAutomation, Some("!Input")),
        KeyBinding::new("ctrl-d", DuplicateSelection, Some("!Input")),
        KeyBinding::new("ctrl-e", SplitClip, Some("!Input")),
        KeyBinding::new("ctrl-j", JoinClips, Some("!Input")),
        KeyBinding::new("ctrl-r", RenameTrack, Some("!Input")),
        KeyBinding::new("backspace", DeleteSelection, Some("!Input")),
        KeyBinding::new("delete", DeleteSelection, Some("!Input")),
        KeyBinding::new("space", TogglePlay, Some("!Input")),
        KeyBinding::new("shift-space", ContinuePlay, Some("!Input")),
        KeyBinding::new("ctrl-space", PlaySelection, Some("!Input")),
        KeyBinding::new("home", StopAndRewind, Some("!Input")),
        KeyBinding::new("f9", ToggleRecord, Some("!Input")),
        KeyBinding::new("ctrl-l", ToggleLoop, Some("!Input")),
        KeyBinding::new("ctrl-shift-f", ToggleFollow, Some("!Input")),
        KeyBinding::new("h", OptimizeTrackHeights, Some("!Input")),
        KeyBinding::new("alt-u", ToggleCollapseAllTracks, Some("!Input")),
    ];

    cx.bind_keys(bindings);

    #[allow(unused_mut)]
    let mut file_items = vec![
        MenuItem::action("New Project", NewProject),
        MenuItem::action("Open Project...", OpenProject),
        MenuItem::separator(),
        MenuItem::action("Save", SaveProject),
        MenuItem::action("Save As...", SaveProjectAs),
    ];

    #[cfg(not(target_os = "macos"))]
    {
        file_items.push(MenuItem::separator());
        file_items.push(MenuItem::action("Settings...", OpenSettings));
        file_items.push(MenuItem::separator());
        file_items.push(MenuItem::action("Quit", RequestQuit));
    }

    let menus = vec![
        Menu {
            name: APP_NAME.into(),
            disabled: false,
            items: vec![
                MenuItem::action("Settings...", OpenSettings),
                MenuItem::separator(),
                MenuItem::action(format!("Quit {APP_NAME}"), RequestQuit),
            ],
        },
        Menu {
            name: "File".into(),
            disabled: false,
            items: file_items,
        },
        Menu {
            name: "Edit".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Undo", Undo),
                MenuItem::action("Redo", Redo),
                MenuItem::separator(),
                MenuItem::action("Copy", CopySelection),
                MenuItem::action("Paste", PasteSelection),
                MenuItem::action("Paste Without Automation", PasteWithoutAutomation),
                MenuItem::action("Duplicate", DuplicateSelection),
                MenuItem::action("Delete", DeleteSelection),
                MenuItem::separator(),
                MenuItem::action("Split Clip", SplitClip),
                MenuItem::action("Join Clips", JoinClips),
                MenuItem::separator(),
                MenuItem::action("Rename Track", RenameTrack),
                MenuItem::separator(),
                MenuItem::action("Command Palette...", ToggleCommandPalette),
            ],
        },
        Menu {
            name: "View".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Show / Hide Browser", ToggleBrowser),
                MenuItem::action("Search in Browser", SearchBrowser),
            ],
        },
        Menu {
            name: "Options".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Follow Playback", ToggleFollow),
                MenuItem::separator(),
                MenuItem::action("Snap to Grid", ToggleSnapToGrid),
                MenuItem::separator(),
                MenuItem::action("Narrow Grid", NarrowGrid),
                MenuItem::action("Widen Grid", WidenGrid),
                MenuItem::separator(),
                MenuItem::action("Optimize Track Heights", OptimizeTrackHeights),
                MenuItem::action("Collapse / Expand All Tracks", ToggleCollapseAllTracks),
            ],
        },
        Menu {
            name: "Transport".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Play / Stop", TogglePlay),
                MenuItem::action("Continue Play", ContinuePlay),
                MenuItem::action("Play Selection", PlaySelection),
                MenuItem::action("Stop", StopTransport),
                MenuItem::action("Stop & Rewind", StopAndRewind),
                MenuItem::separator(),
                MenuItem::action("Record", ToggleRecord),
                MenuItem::action("Loop", ToggleLoop),
            ],
        },
    ];

    cx.set_menus(menus);
}
