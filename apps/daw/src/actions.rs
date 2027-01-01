//! The commands of the app: what each does, its shortcuts, and the menu bar.

use daw_core::{APP_NAME, DawHost};
use gpui_kit::*;

use crate::app::{DawApp, TrackMove};

/// Shortcuts that would type text only work outside of text fields.
const NOT_TYPING: Option<&str> = Some("!Input");
const ALWAYS: Option<&str> = None;

/// Shortcuts that clash with the system or with common use on one platform.
const PLAY_SELECTION: &str = if cfg!(target_os = "macos") { "alt-space" } else { "ctrl-space" };
const FOLLOW: &str = if cfg!(target_os = "macos") { "alt-shift-f" } else { "ctrl-shift-f" };

/// `secondary` in `keys` is Cmd on macOS and Ctrl elsewhere.
fn shortcut(keys: &str, action: impl Action, when: Option<&str>, cx: &App) -> KeyBinding {
    let when = when.map(|when| KeyBindingContextPredicate::parse(when).unwrap().into());
    KeyBinding::load(keys, Box::new(action), when, false, None, cx).expect("a valid shortcut")
}

/// Whether `key` is a shortcut that does not work now, as a text field has the focus. The window has
/// to claim such a key: macOS runs the menu item with that shortcut if nothing else wants the key.
/// It only does so for keys that type no text.
pub fn is_shortcut_off_while_typing(key: &Keystroke, window: &Window, cx: &App) -> bool {
    let not_typing = NOT_TYPING.map(|when| KeyBindingContextPredicate::parse(when).unwrap());
    key.key_char.is_none()
        && cx
            .key_bindings()
            .borrow()
            .all_bindings_for_input(std::slice::from_ref(key))
            .iter()
            .filter_map(KeyBinding::predicate)
            .any(|when| Some(&*when) == not_typing.as_ref() && !when.eval(&window.context_stack()))
}

/// Whether `ev` is a shortcut of `action` that works now.
pub fn is_shortcut_of(action: &dyn Action, ev: &KeystrokeEvent, cx: &App) -> bool {
    let bindings = cx.key_bindings();
    let bindings = bindings.borrow();
    let works = |binding: &KeyBinding| {
        binding.match_keystrokes(std::slice::from_ref(&ev.keystroke)) == Some(false)
            && binding.predicate().is_none_or(|when| when.eval(&ev.context_stack))
    };
    bindings.bindings_for_action(action).any(works)
}

/// Declares an action per command, binds its shortcuts, and runs it on the app.
macro_rules! commands {
    ($($action:ident $($when:ident [$($keys:expr),+])? => |$app:ident, $cx:ident| $run:expr;)*) => {
        actions!(daw, [$($action),*]);

        fn shortcuts(cx: &App) -> Vec<KeyBinding> {
            vec![$($($(shortcut($keys, $action, $when, cx),)+)?)*]
        }

        /// Run the commands of the menu bar, shortcuts and command palette on `app`. They reach it
        /// without the window, which is in use while a key is handled.
        pub fn run_commands_on<H: DawHost>(app: &Entity<DawApp<H>>, cx: &mut App) {
            $({
                let app = app.downgrade();
                cx.on_action(move |_: &$action, cx| {
                    let _ = app.update(cx, |$app, $cx| $run);
                });
            })*
        }
    };
}

commands! {
    NewProject ALWAYS ["secondary-n"] => |app, cx| app.request_new_project(cx);
    OpenProject ALWAYS ["secondary-o"] => |app, cx| app.request_open_project(cx);
    SaveProject ALWAYS ["secondary-s"] => |app, cx| app.save_project(cx);
    SaveProjectAs ALWAYS ["secondary-shift-s"] => |app, cx| app.save_project_as(cx);
    CollectAudioFiles => |app, cx| app.collect_audio_files(cx);
    ShowProjectFolder => |app, cx| app.show_project_folder(cx);
    OpenSettings ALWAYS ["secondary-,"] => |app, cx| app.open_settings(cx);
    ToggleCommandPalette ALWAYS ["secondary-p"] => |app, cx| app.toggle_command_palette(cx);
    ToggleBrowser ALWAYS ["secondary-alt-b"] => |app, cx| app.toggle_browser(cx);
    SearchBrowser ALWAYS ["secondary-f"] => |app, cx| app.search_browser(cx);
    RequestQuit ALWAYS ["secondary-q"] => |app, cx| app.request_quit(cx);

    Undo NOT_TYPING ["secondary-z"] => |app, cx| app.undo(cx);
    Redo NOT_TYPING ["secondary-shift-z"] => |app, cx| app.redo(cx);
    CutSelection NOT_TYPING ["secondary-x"] => |app, cx| app.cut_selection(cx);
    CopySelection NOT_TYPING ["secondary-c"] => |app, cx| app.copy_selection(cx);
    PasteSelection NOT_TYPING ["secondary-v"] => |app, cx| app.paste_selection(cx);
    PasteWithoutAutomation NOT_TYPING ["secondary-shift-v"] => |app, cx| {
        app.paste_selection_without_automation(cx)
    };
    DuplicateSelection NOT_TYPING ["secondary-d"] => |app, cx| app.duplicate_selection(cx);
    DeleteSelection NOT_TYPING ["backspace", "delete"] => |app, cx| app.delete_selection(cx);
    SelectAllNotes NOT_TYPING ["secondary-a"] => |app, cx| app.select_all_notes(cx);
    ClearExpression => |app, cx| app.clear_expression(cx);
    SplitClip NOT_TYPING ["secondary-e"] => |app, cx| app.split_at_selection(cx);
    JoinClips NOT_TYPING ["secondary-j"] => |app, cx| app.join_selection(cx);
    RenameTrack NOT_TYPING ["secondary-r"] => |app, cx| app.request_rename_selected_track(cx);
    MoveTrackUp NOT_TYPING ["alt-up"] => |app, cx| app.move_selected_track(TrackMove::Up, cx);
    MoveTrackDown NOT_TYPING ["alt-down"] => |app, cx| app.move_selected_track(TrackMove::Down, cx);
    MoveTrackToTop => |app, cx| app.move_selected_track(TrackMove::Top, cx);
    MoveTrackToBottom => |app, cx| app.move_selected_track(TrackMove::Bottom, cx);

    TogglePlay NOT_TYPING ["space"] => |app, cx| app.toggle_play(cx);
    ContinuePlay NOT_TYPING ["shift-space"] => |app, cx| app.continue_play(cx);
    PlaySelection NOT_TYPING [PLAY_SELECTION] => |app, cx| app.play_selection(cx);
    PlayFromInsertMarker => |app, cx| app.play_from_insert_marker(cx);
    StopTransport => |app, cx| app.stop_transport(cx);
    StopAndRewind NOT_TYPING ["home"] => |app, cx| app.stop_and_rewind(cx);
    ToggleRecord NOT_TYPING ["f9"] => |app, cx| app.toggle_record(cx);
    ToggleLoop NOT_TYPING ["secondary-l"] => |app, cx| app.toggle_loop(cx);
    ToggleFollow NOT_TYPING [FOLLOW] => |app, cx| app.toggle_follow(cx);

    ToggleFocusMode NOT_TYPING ["n"] => |app, cx| app.toggle_focus_mode(cx);
    ToggleSnapToGrid => |app, cx| app.toggle_snap_to_grid(cx);
    NarrowGrid => |app, cx| app.narrow_grid(cx);
    WidenGrid => |app, cx| app.widen_grid(cx);
    OptimizeTrackHeights NOT_TYPING ["h"] => |app, cx| app.toggle_optimize_track_heights(cx);
    ToggleCollapseAllTracks NOT_TYPING ["alt-u"] => |app, cx| app.toggle_collapse_all_tracks(cx);
}

/// Register the shortcuts and install the native menu bar.
pub fn setup_menus_and_keybindings(cx: &mut App) {
    // Bound before the others, so that menus show the shortcut both platforms have.
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([shortcut("ctrl-y", Redo, NOT_TYPING, cx)]);
    cx.bind_keys(shortcuts(cx));

    #[allow(unused_mut)]
    let mut file_items = vec![
        MenuItem::action("New Project", NewProject),
        MenuItem::action("Open Project...", OpenProject),
        MenuItem::separator(),
        MenuItem::action("Save", SaveProject),
        MenuItem::action("Save As...", SaveProjectAs),
        MenuItem::separator(),
        MenuItem::action("Collect Audio Files", CollectAudioFiles),
        MenuItem::action("Show Project Folder", ShowProjectFolder),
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
                MenuItem::action("Cut", CutSelection),
                MenuItem::action("Copy", CopySelection),
                MenuItem::action("Paste", PasteSelection),
                MenuItem::action("Paste Without Automation", PasteWithoutAutomation),
                MenuItem::action("Duplicate", DuplicateSelection),
                MenuItem::action("Delete", DeleteSelection),
                MenuItem::action("Select All Notes", SelectAllNotes),
                MenuItem::action("Clear Expression", ClearExpression),
                MenuItem::separator(),
                MenuItem::action("Split Clip", SplitClip),
                MenuItem::action("Join Clips", JoinClips),
                MenuItem::separator(),
                MenuItem::action("Rename Track", RenameTrack),
                MenuItem::action("Move Track Up", MoveTrackUp),
                MenuItem::action("Move Track Down", MoveTrackDown),
                MenuItem::action("Move Track to Top", MoveTrackToTop),
                MenuItem::action("Move Track to Bottom", MoveTrackToBottom),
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
                MenuItem::action("Focus Mode", ToggleFocusMode),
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
