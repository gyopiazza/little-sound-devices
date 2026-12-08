//! Global GPUI actions, cross-platform keybindings, and native OS application menu.

use gpui_kit::*;

actions!(
    daw,
    [
        NewSong,
        OpenSong,
        SaveSong,
        SaveSongAs,
        OpenSettings,
        RequestQuit,
        Undo,
        Redo,
        CopySelection,
        PasteSelection,
        DeleteSelection,
        SplitClip,
        JoinClips,
        TogglePlay,
        StopAndRewind,
    ]
);

/// Register global keybindings and install the native application menu bar.
pub fn setup_menus_and_keybindings(cx: &mut App) {
    #[cfg(target_os = "macos")]
    let bindings = vec![
        KeyBinding::new("cmd-n", NewSong, None),
        KeyBinding::new("cmd-o", OpenSong, None),
        KeyBinding::new("cmd-s", SaveSong, None),
        KeyBinding::new("cmd-shift-s", SaveSongAs, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-q", RequestQuit, None),
        KeyBinding::new("cmd-z", Undo, None),
        KeyBinding::new("cmd-shift-z", Redo, None),
        KeyBinding::new("cmd-c", CopySelection, None),
        KeyBinding::new("cmd-v", PasteSelection, None),
        KeyBinding::new("cmd-e", SplitClip, None),
        KeyBinding::new("cmd-j", JoinClips, None),
        KeyBinding::new("backspace", DeleteSelection, None),
        KeyBinding::new("delete", DeleteSelection, None),
        KeyBinding::new("space", TogglePlay, None),
    ];

    #[cfg(not(target_os = "macos"))]
    let bindings = vec![
        KeyBinding::new("ctrl-n", NewSong, None),
        KeyBinding::new("ctrl-o", OpenSong, None),
        KeyBinding::new("ctrl-s", SaveSong, None),
        KeyBinding::new("ctrl-shift-s", SaveSongAs, None),
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("ctrl-q", RequestQuit, None),
        KeyBinding::new("ctrl-z", Undo, None),
        KeyBinding::new("ctrl-y", Redo, None),
        KeyBinding::new("ctrl-shift-z", Redo, None),
        KeyBinding::new("ctrl-c", CopySelection, None),
        KeyBinding::new("ctrl-v", PasteSelection, None),
        KeyBinding::new("ctrl-e", SplitClip, None),
        KeyBinding::new("ctrl-j", JoinClips, None),
        KeyBinding::new("backspace", DeleteSelection, None),
        KeyBinding::new("delete", DeleteSelection, None),
        KeyBinding::new("space", TogglePlay, None),
    ];

    cx.bind_keys(bindings);

    #[allow(unused_mut)]
    let mut file_items = vec![
        MenuItem::action("New Song", NewSong),
        MenuItem::action("Open Song...", OpenSong),
        MenuItem::separator(),
        MenuItem::action("Save", SaveSong),
        MenuItem::action("Save As...", SaveSongAs),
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
            name: "Sonomori DAW".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Settings...", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit Sonomori DAW", RequestQuit),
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
                MenuItem::action("Delete", DeleteSelection),
                MenuItem::separator(),
                MenuItem::action("Split Clip", SplitClip),
                MenuItem::action("Join Clips", JoinClips),
            ],
        },
        Menu {
            name: "Transport".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Play / Pause", TogglePlay),
                MenuItem::action("Stop & Rewind", StopAndRewind),
            ],
        },
    ];

    cx.set_menus(menus);
}
