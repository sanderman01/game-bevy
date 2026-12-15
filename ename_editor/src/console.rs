//! The Console window: captured log events, one line per event, selectable and copyable.
//!
//! The buffer is `ename_engine::log::LogBuffer`, which the engine fills whether or not the
//! editor is linked in. This module only draws it.

use std::{
    borrow::Cow,
    collections::BTreeSet,
    fmt::Write as _,
    time::{Duration, SystemTime},
};

use bevy::{
    app::{App, Plugin},
    ecs::world::World,
    log::Level,
};
use egui::{Align2, Color32, FontId, Key, Modifiers, Rect, Sense, TextStyle, Visuals, pos2, vec2};
use ename_engine::log::{CaptureLevel, DEFAULT_LEVEL, LogBuffer, LogEntryRef};

use crate::windows::{
    DefaultDock, EditorWindow, EditorWindowAppExt, WindowContext, WindowDescriptor,
};

/// Character columns each field takes. Monospace, so a column is a multiple of one glyph width
/// and the eye can scan a field straight down the page. The timestamp is as wide as [`Clock`]
/// makes it and everything after it shifts.
const LEVEL_WIDTH: f32 = 6.;
const TARGET_WIDTH: usize = 24;
const GAP: f32 = 2.;

/// Characters of a message copied out for a row. Well past what fits on a line at any panel width.
const MESSAGE_LIMIT: usize = 512;

/// Drawn in place of a newline. A real one would lay the entry out as two rows and break the
/// uniform row height `ScrollArea::show_rows` needs. The buffer keeps the true text, so a copied
/// backtrace still pastes with its line breaks.
const NEWLINE_GLYPH: char = '⏎';

/// How wide a field the timestamp gets, and so how much of it is shown.
///
/// UTC, because `std` has no notion of a local offset and reading one is unsound in a process
/// with threads. It matches what `LogPlugin` prints to stderr, which is also UTC.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Clock {
    None,
    HoursMinutes,
    #[default]
    Seconds,
    Millis,
}

impl Clock {
    /// Every variant, in the order the menu lists them.
    const ALL: [Self; 4] = [Self::None, Self::HoursMinutes, Self::Seconds, Self::Millis];

    fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::HoursMinutes => "[hh:mm]",
            Self::Seconds => "[hh:mm:ss]",
            Self::Millis => "[hh:mm:ss:mmm]",
        }
    }

    /// Characters the field occupies, which is its label's own width.
    fn width(self) -> f32 {
        match self {
            Self::None => 0.,
            _ => self.label().len() as f32,
        }
    }

    /// Renders one entry's time of day. Empty for [`Clock::None`], so a caller can write it
    /// unconditionally and get no column.
    fn format(self, started: SystemTime, elapsed: f64) -> String {
        if self == Self::None {
            return String::new();
        }
        let Ok(since_epoch) = (started + Duration::from_secs_f64(elapsed.max(0.)))
            .duration_since(SystemTime::UNIX_EPOCH)
        else {
            return String::new();
        };
        let day = since_epoch.as_secs() % 86_400;
        let (hours, minutes, seconds) = (day / 3600, (day % 3600) / 60, day % 60);
        match self {
            Self::None => String::new(),
            Self::HoursMinutes => format!("[{hours:02}:{minutes:02}]"),
            Self::Seconds => format!("[{hours:02}:{minutes:02}:{seconds:02}]"),
            Self::Millis => format!(
                "[{hours:02}:{minutes:02}:{seconds:02}:{:03}]",
                since_epoch.subsec_millis()
            ),
        }
    }
}

/// Every level, most severe first, which is the order the menu lists them in.
const LEVELS: [Level; 5] = [
    Level::ERROR,
    Level::WARN,
    Level::INFO,
    Level::DEBUG,
    Level::TRACE,
];

/// Which levels the list shows. One flag per level rather than a minimum severity, so a noisy
/// level can be dropped without losing the quieter ones below it.
///
/// It drives capture as well as display: ticking Debug or Trace raises
/// `ename_engine::log::CaptureLevel`, because a level nobody is looking at should not be costing
/// a formatted message per callsite. Raising it is not retroactive, so what happened before the
/// tick is gone. A target `RUST_LOG` pins lower never arrives either.
#[derive(Clone, Copy)]
struct LevelFilter([bool; LEVELS.len()]);

impl Default for LevelFilter {
    fn default() -> Self {
        // Debug and trace off: nothing captures them until someone ticks the box.
        Self([true, true, true, false, false])
    }
}

impl LevelFilter {
    /// The level the buffer has to capture at for every ticked box to have rows to show.
    ///
    /// Never below `DEFAULT_LEVEL`, so unticking Info does not throw away entries that ticking it
    /// again would want back. `LEVELS` runs most severe first and `tracing::Level` orders by
    /// verbosity, so the last ticked one is the most verbose and `max` keeps the floor.
    fn capture_level(self) -> Level {
        LEVELS
            .into_iter()
            .filter(|level| self.allows(*level))
            .fold(DEFAULT_LEVEL, Level::max)
    }

    fn allows(self, level: Level) -> bool {
        LEVELS
            .iter()
            .position(|candidate| *candidate == level)
            .is_none_or(|index| self.0[index])
    }
}

struct ConsoleState {
    /// Selected rows by sequence number, not by index: the ring drops from the front, so an index
    /// would slide onto a different row as the buffer wraps. Ordered, so a copy comes out
    /// chronological.
    selected: BTreeSet<u64>,
    /// Where a shift-click measures its range from.
    anchor: Option<u64>,
    /// The row the detail pane shows: the last one clicked, whatever the modifiers did to the
    /// selection around it.
    detail: Option<u64>,
    /// Which levels the list shows.
    levels: LevelFilter,
    /// How much of the timestamp each row carries.
    clock: Clock,
    /// Stick to the newest entry until the user scrolls away.
    follow_tail: bool,
    /// Whether the keyboard shortcuts are this panel's. Tracked here rather than through egui's
    /// focus ring because the console is not a widget, and a press outside it has to hand Ctrl+C
    /// back to the inspector's text fields.
    focused: bool,
}

impl Default for ConsoleState {
    fn default() -> Self {
        Self {
            selected: BTreeSet::new(),
            anchor: None,
            detail: None,
            levels: LevelFilter::default(),
            clock: Clock::default(),
            follow_tail: true,
            focused: false,
        }
    }
}

/// Registers the Console window.
pub(crate) struct ConsoleWindowPlugin;

impl Plugin for ConsoleWindowPlugin {
    fn build(&self, app: &mut App) {
        app.register_editor_window(WindowDescriptor {
            title: "Console",
            dock: DefaultDock::Bottom,
            create: |world| {
                Box::new(Console {
                    state: ConsoleState::default(),
                    capture: world.get_resource::<CaptureLevel>().cloned(),
                })
            },
        });
    }
}

/// The open Console. Its filters and selection go with it when it closes.
struct Console {
    state: ConsoleState,
    capture: Option<CaptureLevel>,
}

impl EditorWindow for Console {
    fn ui(&mut self, ui: &mut egui::Ui, cx: &mut WindowContext) {
        draw(ui, &mut self.state, cx.world);
        // Drawn first: a level change rebuilds `tracing`'s callsite interest cache, so it waits
        // until the panel is drawn rather than happening between two of its widgets.
        if let Some(capture) = &self.capture {
            capture.set(self.state.levels.capture_level());
        }
    }
}

/// A closed Console asks for no more than the default: Debug or Trace it had ticked would
/// otherwise keep every such callsite formatting with nothing to show it.
impl Drop for Console {
    fn drop(&mut self) {
        if let Some(capture) = &self.capture {
            capture.set(DEFAULT_LEVEL);
        }
    }
}

fn draw(ui: &mut egui::Ui, state: &mut ConsoleState, world: &World) {
    let Some(buffer) = world.get_resource::<LogBuffer>().cloned() else {
        ui.label("No log buffer. `EnginePlugins` installs one.");
        return;
    };

    // Nothing below draws while the buffer is locked. Every `read` here copies what it needs and
    // gets out, because a thread that logs while holding this lock deadlocks against itself, and
    // egui logs through the `log` crate from inside the very calls this panel makes.
    let levels = state.levels;
    let (visible, total) = buffer.read(|view| {
        let visible: Vec<u64> = view
            .iter()
            .filter(|entry| levels.allows(entry.level))
            .map(|entry| entry.sequence)
            .collect();
        (visible, view.len())
    });
    let dropped = buffer.dropped();

    // A row the filter hides cannot be seen, so it must not sit in a selection Ctrl+C would copy.
    // `visible` ascends, so this drops sequences that have aged out of the ring in the same pass.
    state
        .selected
        .retain(|sequence| visible.binary_search(sequence).is_ok());
    if state
        .detail
        .is_some_and(|sequence| visible.binary_search(&sequence).is_err())
    {
        state.detail = None;
    }

    let mut clear = false;
    ui.horizontal(|ui| {
        if visible.len() == total {
            ui.label(format!("{total} entries"));
        } else {
            ui.label(format!("{} of {total} entries", visible.len()));
        }
        if !state.selected.is_empty() {
            ui.label(format!("{} selected", state.selected.len()));
        }
        if dropped > 0 {
            ui.label(format!("{dropped} dropped"))
                .on_hover_text("Events that arrived while the console held the buffer.");
        }
        ui.menu_button("Levels ⏷", |ui| {
            for (flag, level) in state.levels.0.iter_mut().zip(LEVELS) {
                ui.checkbox(flag, level.as_str());
            }
        });
        ui.menu_button("Time ⏷", |ui| {
            for clock in Clock::ALL {
                ui.radio_value(&mut state.clock, clock, clock.label());
            }
        })
        .response
        .on_hover_text("UTC, like the terminal's own timestamps.");
        ui.checkbox(&mut state.follow_tail, "Follow");
        clear = ui.button("Clear").clicked();
    });
    ui.separator();

    // Added before the list, so what it takes is gone from the list's available space.
    detail(ui, state, &buffer);

    // Focus is the list's, not the whole tab's. A press in the detail pane hands Ctrl+C to the
    // text there, which does its own selection.
    let list = ui.available_rect_before_wrap();
    if ui.input(|i| i.pointer.any_pressed()) {
        state.focused = ui.rect_contains_pointer(list);
    }
    shortcuts(ui, state, &buffer, &visible);
    rows(ui, state, &buffer, &visible);

    if clear {
        buffer.clear();
        state.selected.clear();
        state.anchor = None;
        state.detail = None;
    }
}

/// The full text of one entry, wrapped and selectable, under a resizable splitter.
///
/// The list flattens a message onto one row and clips it at the panel edge, so this is the only
/// place a long message or a backtrace can be read whole.
fn detail(ui: &mut egui::Ui, state: &ConsoleState, buffer: &LogBuffer) {
    // Copied before the panel is built, so the buffer is not locked while egui lays it out.
    let started = buffer.started();
    let entry = state.detail.and_then(|sequence| {
        buffer.read(|view| {
            view.by_sequence(sequence)
                .map(|entry| text_of(entry, started, state.clock))
        })
    });
    let line = ui.text_style_height(&TextStyle::Monospace);
    egui::Panel::bottom(ui.id().with("detail"))
        .resizable(true)
        // Two lines of text, plus the frame's own 2 point margin top and bottom.
        .default_size(line * 2. + 4.)
        .min_size(line)
        .show(ui, |ui| {
            // egui stores the height the contents used and reuses it as the panel's height next
            // frame, with `min_size` as the only floor. Without this the pane would be one line
            // tall while nothing is selected and jump to the message's height once something is,
            // instead of staying where `default_size` or the user's drag put it.
            ui.set_min_height(ui.available_height());

            let Some(entry) = entry else {
                ui.label("Select an entry.");
                return;
            };
            egui::ScrollArea::vertical()
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(entry).monospace())
                            .wrap()
                            .selectable(true),
                    );
                });
        });
}

fn shortcuts(ui: &egui::Ui, state: &mut ConsoleState, buffer: &LogBuffer, visible: &[u64]) {
    if !state.focused {
        return;
    }
    let (select_all, copy) = ui.input_mut(|i| {
        (
            i.consume_key(Modifiers::COMMAND, Key::A),
            i.consume_key(Modifiers::COMMAND, Key::C),
        )
    });

    if select_all {
        state.selected = visible.iter().copied().collect();
        state.anchor = visible.first().copied();
    }
    if copy {
        let text = clipboard_text(state, buffer);
        if !text.is_empty() {
            ui.ctx().copy_text(text);
        }
    }
}

/// Builds the clipboard out of the buffer rather than out of what was drawn.
///
/// egui's own cross-label selection accumulates the clipboard while it draws, which would drop
/// every selected row that is scrolled out of view. Reading by sequence is right at any scroll
/// position, and the selection is ordered, so the copy comes out chronological.
fn clipboard_text(state: &ConsoleState, buffer: &LogBuffer) -> String {
    let started = buffer.started();
    buffer.read(|view| {
        let mut text = String::new();
        for entry in state
            .selected
            .iter()
            .filter_map(|sequence| view.by_sequence(*sequence))
        {
            let _ = writeln!(text, "{}", text_of(entry, started, state.clock));
        }
        text
    })
}

/// One entry as a line of text: the detail pane's whole content, and one line of a copy.
///
/// It carries the same timestamp the rows do, so what you copy is what you were looking at.
fn text_of(entry: LogEntryRef<'_>, started: SystemTime, clock: Clock) -> String {
    let time = clock.format(started, entry.timestamp);
    let separator = if time.is_empty() { "" } else { "  " };
    format!(
        "{time}{separator}{:<5}  {}  {}",
        entry.level.as_str(),
        entry.target_name,
        entry.message
    )
}

/// Fixed row geometry, measured once per frame.
struct Columns {
    font: FontId,
    char_width: f32,
    row_height: f32,
    clock: Clock,
}

impl Columns {
    /// Where each field starts, in characters from the left edge. The timestamp is first and its
    /// width decides the rest, so turning it off slides every column left rather than leaving a
    /// gap.
    fn level(&self) -> f32 {
        if self.clock == Clock::None {
            0.
        } else {
            self.clock.width() + GAP
        }
    }

    fn target(&self) -> f32 {
        self.level() + LEVEL_WIDTH
    }

    fn message(&self) -> f32 {
        self.target() + TARGET_WIDTH as f32 + 1.
    }
}

fn rows(ui: &mut egui::Ui, state: &mut ConsoleState, buffer: &LogBuffer, visible: &[u64]) {
    let font = TextStyle::Monospace.resolve(ui.style());
    let char_width = ui.ctx().fonts_mut(|fonts| fonts.glyph_width(&font, ' '));
    let row_height = ui.text_style_height(&TextStyle::Monospace);
    let columns = Columns {
        font,
        char_width,
        row_height,
        clock: state.clock,
    };

    ui.spacing_mut().item_spacing.y = 0.;
    // A `ScrollArea` clips its contents to its own rect grown by `clip_rect_margin`, then clamps
    // that to the parent's clip rect, which here is the whole tab. So a partly scrolled row bled
    // three points past the splitter and painted over the detail pane's first line. Clamping the
    // parent's clip rect to what is left of the tab is what stops it.
    // Give the list a whole number of rows and put the remainder above it. A viewport that is a
    // whole multiple of the row height keeps the top row whole whenever the bottom one is, which
    // is every position `stick_to_bottom` and a snapped offset can reach.
    let remainder = ui.available_height() % row_height;
    ui.advance_cursor_after_rect(Rect::from_min_size(
        ui.available_rect_before_wrap().min,
        vec2(0., remainder),
    ));
    ui.shrink_clip_rect(ui.available_rect_before_wrap());

    // Vertical only. A row is exactly as wide as the panel and the painter clips what runs past
    // the right edge, so a long message costs no horizontal scrollbar. The detail pane below is
    // where such a message is read in full.
    let output = egui::ScrollArea::vertical()
        .auto_shrink([false; 2])
        // The default floor is 64 points. A pane shorter than that made the scroll area overflow
        // its slot, so the newest row, the one `stick_to_bottom` scrolls to, was drawn under the
        // detail pane and clipped away.
        .min_scrolled_height(0.)
        .stick_to_bottom(state.follow_tail)
        .show_rows(ui, row_height, visible.len(), |ui, drawn| {
            // One lock for the fifty-odd rows on screen, released before any of them is painted.
            let started = buffer.started();
            let drawn: Vec<Row> = buffer.read(|view| {
                visible[drawn.start.min(visible.len())..drawn.end.min(visible.len())]
                    .iter()
                    .filter_map(|sequence| view.by_sequence(*sequence))
                    .map(|entry| Row::of(entry, started, state.clock))
                    .collect()
            });
            for entry in &drawn {
                row(ui, state, entry, &columns);
            }
        });

    // Snap a hand-scrolled offset onto a row boundary, but only once the scrolling has settled.
    // Rounding mid-flick would fight the wheel's own smoothing and read as stutter.
    let settled = ui.input(|i| i.smooth_scroll_delta == egui::Vec2::ZERO && !i.pointer.any_down());
    let snapped = (output.state.offset.y / row_height).round() * row_height;
    if settled && (snapped - output.state.offset.y).abs() > 0.5 {
        let mut scroll = output.state;
        scroll.offset.y = snapped;
        scroll.store(ui.ctx(), output.id);
        ui.ctx().request_repaint();
    }

    // One click target for the whole list, not one per row. egui lays a frame out twice when a
    // size changes, the two passes scroll to different places, and a row's rect then belongs to
    // a different row each pass. Registering a widget per row makes that egui's
    // "changed id between passes" warning; hit-testing the pointer against the scroll offset
    // sidesteps it and costs one widget instead of fifty.
    let clicked = ui.interact(output.inner_rect, ui.id().with("rows"), Sense::click());
    if clicked.clicked()
        && let Some(pointer) = clicked.interact_pointer_pos()
    {
        let y = pointer.y - output.inner_rect.top() + output.state.offset.y;
        let index = (y / row_height) as usize;
        if let Some(sequence) = visible.get(index) {
            let modifiers = ui.input(|i| i.modifiers);
            click(state, *sequence, modifiers, visible);
        }
    }
}

/// One row as it is drawn, copied out of the buffer so the lock is not held while egui paints.
struct Row {
    sequence: u64,
    time: String,
    level: Level,
    target: String,
    message: String,
}

impl Row {
    fn of(entry: LogEntryRef<'_>, started: SystemTime, clock: Clock) -> Self {
        Self {
            sequence: entry.sequence,
            time: clock.format(started, entry.timestamp),
            level: entry.level,
            target: truncate_left(entry.target_name, TARGET_WIDTH).into_owned(),
            // Clipped at the panel edge long before this, so the tail of a backtrace is not worth
            // copying every frame. The detail pane reads the entry whole.
            message: flatten(entry.message).chars().take(MESSAGE_LIMIT).collect(),
        }
    }
}

fn row(ui: &mut egui::Ui, state: &ConsoleState, entry: &Row, columns: &Columns) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), columns.row_height));
    if !ui.is_rect_visible(rect) {
        return;
    }
    if state.selected.contains(&entry.sequence) {
        ui.painter()
            .rect_filled(rect, 0., ui.visuals().selection.bg_fill);
    }
    paint(ui, rect, entry, columns);
}

fn paint(ui: &egui::Ui, rect: Rect, entry: &Row, columns: &Columns) {
    let painter = ui.painter();
    let visuals = ui.visuals();
    let colour = level_colour(visuals, entry.level);
    let at = |column: f32| pos2(rect.left() + column * columns.char_width, rect.center().y);

    painter.text(
        at(0.),
        Align2::LEFT_CENTER,
        &entry.time,
        columns.font.clone(),
        visuals.weak_text_color(),
    );
    painter.text(
        at(columns.level()),
        Align2::LEFT_CENTER,
        entry.level.as_str(),
        columns.font.clone(),
        colour,
    );
    painter.text(
        at(columns.target()),
        Align2::LEFT_CENTER,
        &entry.target,
        columns.font.clone(),
        visuals.weak_text_color(),
    );
    painter.text(
        at(columns.message()),
        Align2::LEFT_CENTER,
        &entry.message,
        columns.font.clone(),
        colour,
    );
}

fn level_colour(visuals: &Visuals, level: Level) -> Color32 {
    if level == Level::ERROR {
        visuals.error_fg_color
    } else if level == Level::WARN {
        visuals.warn_fg_color
    } else if level == Level::INFO {
        visuals.text_color()
    } else {
        visuals.weak_text_color()
    }
}

/// Keeps the tail of a module path, which is the part that identifies it.
fn truncate_left(text: &str, width: usize) -> Cow<'_, str> {
    let count = text.chars().count();
    if count <= width {
        return Cow::Borrowed(text);
    }
    let tail: String = text.chars().skip(count - width + 1).collect();
    Cow::Owned(format!("…{tail}"))
}

fn flatten(message: &str) -> Cow<'_, str> {
    if message.contains(['\n', '\r']) {
        Cow::Owned(
            message
                .replace('\r', "")
                .replace('\n', &NEWLINE_GLYPH.to_string()),
        )
    } else {
        Cow::Borrowed(message)
    }
}

/// Applies one click to the selection. `visible` is the sequence number of every row the list
/// currently shows, ascending. Separate from drawing so it can be tested without a buffer or an
/// egui context.
fn click(state: &mut ConsoleState, sequence: u64, modifiers: Modifiers, visible: &[u64]) {
    state.detail = Some(sequence);
    if modifiers.command {
        if !state.selected.remove(&sequence) {
            state.selected.insert(sequence);
        }
        return;
    }
    if modifiers.shift
        && let Some(anchor) = state.anchor
        && !visible.is_empty()
    {
        // A range of rows, not of sequence numbers, so it covers what is between the two clicks
        // on screen and nothing the filter hides between them. `partition_point` also absorbs an
        // anchor that has since aged out or been filtered away, by taking the nearest row left.
        let last = visible.len() - 1;
        let anchor_row = visible
            .partition_point(|candidate| *candidate < anchor)
            .min(last);
        let clicked_row = visible
            .partition_point(|candidate| *candidate < sequence)
            .min(last);
        let (from, to) = if anchor_row <= clicked_row {
            (anchor_row, clicked_row)
        } else {
            (clicked_row, anchor_row)
        };
        state.selected = visible[from..=to].iter().copied().collect();
        return;
    }
    state.selected.clear();
    state.selected.insert(sequence);
    state.anchor = Some(sequence);
}

#[cfg(test)]
mod tests {
    use super::{Clock, Columns, ConsoleState, LEVELS, LevelFilter, click, flatten, truncate_left};
    use bevy::log::Level;
    use egui::Modifiers;
    use std::time::{Duration, SystemTime};

    /// Every row in a buffer holding 0..=10, unfiltered.
    fn all() -> Vec<u64> {
        (0..=10).collect()
    }

    #[test]
    fn closing_the_console_drops_capture_back_to_the_default_level() {
        use super::{CaptureLevel, Console, ConsoleWindowPlugin, DEFAULT_LEVEL};
        use crate::inspector::InspectorSelection;
        use crate::windows::{EditorWindow, WindowContext, WindowRegistry};
        use bevy::app::App;
        use bevy_inspector_egui::bevy_inspector::hierarchy::SelectedEntities;

        let mut app = App::new();
        // The reload handle is weak: the layer has to outlive the test.
        let _layer = ename_engine::log::capture_layer(&mut app);
        app.add_plugins(ConsoleWindowPlugin);
        let descriptor = *app
            .world()
            .resource::<WindowRegistry>()
            .iter()
            .next()
            .unwrap();
        assert_eq!(descriptor.title, "Console");
        let capture = app.world().resource::<CaptureLevel>().clone();
        let mut console = Console {
            state: ConsoleState {
                levels: LevelFilter([true; LEVELS.len()]),
                ..ConsoleState::default()
            },
            capture: Some(capture.clone()),
        };

        // Trace ticked, as the Levels menu would leave it; one pass applies it.
        let (mut selected, mut inspected) =
            (SelectedEntities::default(), InspectorSelection::Entities);
        let mut output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            let mut cx = WindowContext {
                world: app.world_mut(),
                selected_entities: &mut selected,
                inspected: &mut inspected,
                open_request: None,
            };
            console.ui(ui, &mut cx);
        });
        output.textures_delta.clear();
        assert_eq!(capture.get(), Level::TRACE);

        drop(console);
        assert_eq!(capture.get(), DEFAULT_LEVEL);
    }

    #[test]
    fn a_plain_click_replaces_the_selection_and_moves_the_anchor() {
        let mut state = ConsoleState::default();
        click(&mut state, 5, Modifiers::NONE, &all());
        click(&mut state, 7, Modifiers::NONE, &all());

        assert_eq!(state.selected.iter().copied().collect::<Vec<_>>(), [7]);
        assert_eq!(state.anchor, Some(7));
        assert_eq!(state.detail, Some(7));
    }

    #[test]
    fn a_shift_click_range_is_clamped_to_what_the_buffer_still_holds() {
        let mut state = ConsoleState::default();
        click(&mut state, 2, Modifiers::NONE, &all());
        // Entries 0..=3 have since aged out.
        click(
            &mut state,
            6,
            Modifiers::SHIFT,
            &(4..=10).collect::<Vec<_>>(),
        );

        assert_eq!(
            state.selected.iter().copied().collect::<Vec<_>>(),
            [4, 5, 6]
        );
    }

    #[test]
    fn a_shift_click_selects_only_the_rows_the_filter_shows() {
        let mut state = ConsoleState::default();
        let visible = [1, 4, 5, 9];
        click(&mut state, 1, Modifiers::NONE, &visible);
        click(&mut state, 5, Modifiers::SHIFT, &visible);

        assert_eq!(
            state.selected.iter().copied().collect::<Vec<_>>(),
            [1, 4, 5]
        );
    }

    #[test]
    fn a_shift_click_backwards_selects_the_same_range() {
        let mut state = ConsoleState::default();
        click(&mut state, 8, Modifiers::NONE, &all());
        click(&mut state, 6, Modifiers::SHIFT, &all());

        assert_eq!(
            state.selected.iter().copied().collect::<Vec<_>>(),
            [6, 7, 8]
        );
    }

    #[test]
    fn a_ctrl_click_toggles_one_row_and_leaves_the_anchor_alone() {
        let mut state = ConsoleState::default();
        click(&mut state, 3, Modifiers::NONE, &all());
        click(&mut state, 9, Modifiers::COMMAND, &all());
        assert_eq!(state.selected.iter().copied().collect::<Vec<_>>(), [3, 9]);
        assert_eq!(state.anchor, Some(3));

        click(&mut state, 9, Modifiers::COMMAND, &all());
        assert_eq!(state.selected.iter().copied().collect::<Vec<_>>(), [3]);
        assert_eq!(state.anchor, Some(3));
        // The detail pane follows the click, not the anchor.
        assert_eq!(state.detail, Some(9));
    }

    #[test]
    fn the_default_filter_hides_debug_and_trace_only() {
        let filter = LevelFilter::default();
        assert!(filter.allows(Level::ERROR));
        assert!(filter.allows(Level::WARN));
        assert!(filter.allows(Level::INFO));
        assert!(!filter.allows(Level::DEBUG));
        assert!(!filter.allows(Level::TRACE));
    }

    #[test]
    fn a_timestamp_is_the_wall_clock_the_entry_landed_on() {
        // 13:45:56.700 UTC, reached as an anchor 89 seconds before it plus those 89 seconds.
        let started = SystemTime::UNIX_EPOCH + Duration::from_millis(49_467_700);
        let elapsed = 89.;

        assert_eq!(Clock::None.format(started, elapsed), "");
        assert_eq!(Clock::HoursMinutes.format(started, elapsed), "[13:45]");
        assert_eq!(Clock::Seconds.format(started, elapsed), "[13:45:56]");
        assert_eq!(Clock::Millis.format(started, elapsed), "[13:45:56:700]");

        // Every label is as wide as the field it names, so the columns after it line up.
        for clock in Clock::ALL {
            assert_eq!(clock.format(started, elapsed).len() as f32, clock.width());
        }
    }

    #[test]
    fn turning_the_timestamp_off_slides_the_columns_left() {
        let columns = |clock| Columns {
            font: egui::FontId::monospace(12.),
            char_width: 1.,
            row_height: 1.,
            clock,
        };
        assert_eq!(columns(Clock::None).level(), 0.);
        assert_eq!(columns(Clock::Seconds).level(), 12.);
        assert!(columns(Clock::Millis).message() > columns(Clock::None).message());
    }

    #[test]
    fn capture_follows_the_most_verbose_ticked_level() {
        assert_eq!(LevelFilter::default().capture_level(), Level::INFO);

        let mut filter = LevelFilter::default();
        filter.0[3] = true;
        assert_eq!(filter.capture_level(), Level::DEBUG);
        filter.0[4] = true;
        assert_eq!(filter.capture_level(), Level::TRACE);

        // Unticking everything still captures at the floor, so the rows come back on a re-tick.
        assert_eq!(
            LevelFilter([false; LEVELS.len()]).capture_level(),
            Level::INFO
        );
    }

    #[test]
    fn a_flag_belongs_to_the_level_at_its_own_position() {
        for (index, level) in LEVELS.into_iter().enumerate() {
            let mut filter = LevelFilter([false; LEVELS.len()]);
            filter.0[index] = true;
            assert!(filter.allows(level));
            assert_eq!(
                LEVELS.iter().filter(|other| filter.allows(**other)).count(),
                1
            );
        }
    }

    #[test]
    fn a_module_path_keeps_its_tail() {
        assert_eq!(truncate_left("bevy::render", 24), "bevy::render");
        assert_eq!(truncate_left("abcdefghij", 5), "…ghij");
    }

    #[test]
    fn a_multiline_message_draws_as_one_row() {
        assert_eq!(flatten("one\r\ntwo"), "one⏎two");
        assert_eq!(flatten("plain"), "plain");
    }
}
