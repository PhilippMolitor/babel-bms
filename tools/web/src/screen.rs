//! The display's layout: the copy being edited here, and how it gets to the
//! board.
//!
//! The board shows changes at once, so there is no "apply": [`Sync`] compares
//! the edited layout with what the board has and sends one difference at a
//! time, each after the board answered the last. A drag that is faster than
//! the link just skips positions.

use bms_console::{
    Command, DisplayState, DisplayStatus, DisplayUpdate, LayoutAction, LayoutStatus, LayoutUpdate,
};
use bms_display::panel::{Panel, PanelSettings};
use bms_display::{Block, Engine, Layout, MAX_BLOCKS};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::board::send;

/// A command the board hasn't answered yet.
#[derive(Debug, Clone, PartialEq)]
enum Sent {
    /// Reads the layout, or replaces it by the saved or the default one.
    Load,
    Read(u8),
    Block(usize, Block),
    /// The theme and the number of blocks.
    Rest(Box<Layout>),
    Save,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Sync {
    /// The layout on the board, once read.
    board: Option<Layout>,
    /// The layout as far as it is read, and how many blocks it has.
    reading: Option<(Layout, u8)>,
    sent: Option<Sent>,
    /// To do once the board has every change.
    save: bool,
    /// How to load the layout; `None` reads the one the board shows.
    load: Option<LayoutAction>,
    /// The board refused to tell its layout: it has no display.
    refused: bool,
    /// Keep the edited layout when the board's is read: it restarted, and
    /// lost what wasn't saved.
    keep: bool,
}

impl Sync {
    /// The next thing to tell the board. `None` while it owes an answer, or
    /// when there is nothing left to do.
    fn next(&mut self, draft: Option<&Layout>) -> Option<Command> {
        if self.sent.is_some() || self.refused {
            return None;
        }
        let (sent, command) = match (&self.board, &self.reading, draft) {
            (Some(board), _, Some(draft)) => {
                let changed = (0..).zip(&draft.blocks).find(|(i, b)| {
                    let i: usize = *i;
                    board.blocks.get(i) != Some(*b)
                });
                if let Some((i, b)) = changed {
                    let n = u8::try_from(i).ok()?;
                    (Sent::Block(i, b.clone()), Command::SetBlock(n, b.clone()))
                } else if board != draft {
                    let update = LayoutUpdate {
                        count: u8::try_from(draft.blocks.len()).ok(),
                        ..LayoutUpdate::theme(&draft.theme)
                    };
                    (Sent::Rest(Box::new(draft.clone())), Command::Layout(update))
                } else if self.save {
                    self.save = false;
                    let save = LayoutUpdate::action(LayoutAction::Save);
                    (Sent::Save, Command::Layout(save))
                } else {
                    return None;
                }
            }
            (_, Some((l, _)), _) => {
                let n = u8::try_from(l.blocks.len()).ok()?;
                (Sent::Read(n), Command::ReadBlock(n))
            }
            _ => {
                let update = LayoutUpdate {
                    action: self.load.take(),
                    ..LayoutUpdate::default()
                };
                (Sent::Load, Command::Layout(update))
            }
        };
        self.sent = Some(sent);
        Some(command)
    }

    /// A `LAYOUT` line. Gives the layout if that is all of it.
    fn on_layout(&mut self, s: &LayoutStatus) -> Option<Layout> {
        match self.sent.take() {
            Some(Sent::Load) => {
                let l = Layout {
                    theme: s.theme,
                    ..Layout::default()
                };
                self.reading = Some((l, s.count));
                self.read()
            }
            Some(Sent::Rest(l)) => {
                self.board = Some(*l);
                None
            }
            Some(Sent::Save) => None,
            // For another page on the same board.
            other => {
                self.sent = other;
                None
            }
        }
    }

    /// A `BLOCK` line. Gives the layout if that was its last block.
    fn on_block(&mut self, n: u8, b: Block) -> Option<Layout> {
        match self.sent.take() {
            Some(Sent::Read(at)) if at == n => {
                let (l, _) = self.reading.as_mut()?;
                let _ = l.blocks.push(b);
                self.read()
            }
            Some(Sent::Block(i, sent)) if i == usize::from(n) => {
                let blocks = &mut self.board.as_mut()?.blocks;
                match blocks.get_mut(i) {
                    Some(have) => *have = sent,
                    None => {
                        let _ = blocks.push(sent);
                    }
                }
                None
            }
            other => {
                self.sent = other;
                None
            }
        }
    }

    /// The layout, if all of it is here.
    fn read(&mut self) -> Option<Layout> {
        let (l, count) = self.reading.take()?;
        if l.blocks.len() < usize::from(count).min(MAX_BLOCKS) {
            self.reading = Some((l, count));
            return None;
        }
        self.board = Some(l.clone());
        (!std::mem::take(&mut self.keep)).then_some(l)
    }

    /// The board refused what was sent last: start over from what it has.
    /// Whether that was ours at all.
    fn on_error(&mut self) -> bool {
        let Some(sent) = self.sent.take() else {
            return false;
        };
        *self = Self {
            refused: sent == Sent::Load,
            ..Self::default()
        };
        true
    }

    /// Nothing the board hasn't got.
    fn idle(&self, draft: &Layout) -> bool {
        self.sent.is_none() && self.board.as_ref() == Some(draft)
    }
}

/// How long the board may take to answer before the command counts as lost.
const ANSWER_MS: u32 = 2000;

/// How long replacing the whole layout may take: a command for each block.
const REPLACE_SECS: u32 = 20;

/// The display as the page knows it; all `Copy` handles.
#[derive(Clone, Copy)]
pub(crate) struct Screen {
    /// `None` until the board says.
    pub(crate) status: RwSignal<Option<DisplayStatus>>,
    /// The layout as edited here, once read from the board.
    pub(crate) layout: RwSignal<Option<Layout>>,
    /// The layout on the board is the saved one.
    pub(crate) saved: RwSignal<bool>,
    /// The board has every change made here.
    sent: RwSignal<bool>,
    sync: StoredValue<Sync>,
    /// Counts commands, to tell whether one was answered in time.
    sends: StoredValue<u32>,
}

impl Screen {
    pub(crate) fn new() -> Self {
        Self {
            status: RwSignal::new(None),
            layout: RwSignal::new(None),
            saved: RwSignal::new(true),
            sent: RwSignal::new(true),
            sync: StoredValue::new(Sync::default()),
            sends: StoredValue::new(0),
        }
    }

    /// The board is gone.
    pub(crate) fn clear(self) {
        self.status.set(None);
        self.layout.set(None);
        self.sync.set_value(Sync::default());
    }

    /// The board answers again, perhaps after a restart: compare the layout
    /// here with the one it has now.
    pub(crate) fn reconnected(self) {
        self.sync.set_value(Sync {
            keep: self.layout.with_untracked(Option::is_some),
            ..Sync::default()
        });
    }

    pub(crate) fn panel(self) -> Option<&'static Panel> {
        self.status.with(|s| s.as_ref()?.settings.panel)
    }

    pub(crate) fn size(self) -> Option<(u16, u16)> {
        self.status.with(|s| s.as_ref()?.settings.size())
    }

    pub(crate) fn on_display(self, d: DisplayStatus) {
        let screen = |s: &PanelSettings| (s.panel.map(|p| p.id), s.size());
        let same = self
            .status
            .with_untracked(|s| s.as_ref().map(|s| screen(&s.settings)))
            == Some(screen(&d.settings));
        let chosen = d.settings.panel.is_some();
        self.status.set(Some(d));
        if !same {
            self.layout.set(None);
            self.sync.set_value(Sync::default());
        }
        if chosen {
            self.pump();
        }
    }

    pub(crate) fn on_layout(self, s: &LayoutStatus) {
        self.saved.set(s.saved);
        self.read(|sync| sync.on_layout(s));
    }

    pub(crate) fn on_block(self, n: u8, b: Block) {
        self.read(|sync| sync.on_block(n, b));
    }

    fn read(self, f: impl FnOnce(&mut Sync) -> Option<Layout>) {
        if let Some(l) = self.sync.try_update_value(f).flatten() {
            self.layout.set(Some(l));
        }
        self.pump();
    }

    pub(crate) fn on_error(self) {
        if self.sync.try_update_value(Sync::on_error) == Some(true) {
            self.pump();
        }
    }

    pub(crate) fn set_panel(self, u: DisplayUpdate) {
        send(Command::Display(u));
    }

    /// Sends the next change, if the board is ready for it.
    fn pump(self) {
        let command = self.layout.with_untracked(|draft| {
            self.sync
                .try_update_value(|s| s.next(draft.as_ref()))
                .flatten()
        });
        let Some(command) = command else {
            let sent = self.layout.with_untracked(|l| {
                l.as_ref()
                    .is_none_or(|l| self.sync.with_value(|s| s.idle(l)))
            });
            return self.sent.set(sent);
        };
        self.sent.set(false);
        if matches!(command, Command::SetBlock(..)) {
            self.saved.set(false);
        }
        send(command);
        let turn = self.sends.get_value().wrapping_add(1);
        self.sends.set_value(turn);
        spawn_local(async move {
            TimeoutFuture::new(ANSWER_MS).await;
            if self.sends.try_get_value() == Some(turn)
                && self.sync.with_value(|s| s.sent.is_some())
                && self.status.with_untracked(Option::is_some)
            {
                self.sync.update_value(|s| s.sent = None);
                self.pump();
            }
        });
    }

    /// Changes the layout, unless the result can't be shown.
    pub(crate) fn edit(self, f: impl FnOnce(&mut Layout)) -> bool {
        let Some((p, (w, h))) = self.panel_untracked() else {
            return false;
        };
        let Some(mut l) = self.layout.get_untracked() else {
            return false;
        };
        f(&mut l);
        if !fits(&l, w, h, p.color) {
            return false;
        }
        if self.layout.with_untracked(|now| now.as_ref() != Some(&l)) {
            self.layout.set(Some(l));
            self.pump();
        }
        true
    }

    pub(crate) fn panel_untracked(self) -> Option<(&'static Panel, (u16, u16))> {
        self.status.with_untracked(|s| {
            let s = &s.as_ref()?.settings;
            s.panel.zip(s.size())
        })
    }

    pub(crate) fn save(self) {
        self.sync.update_value(|s| s.save = true);
        self.pump();
    }

    /// Drops the changes for the saved layout, or the panel's default one.
    pub(crate) fn load(self, action: LayoutAction) {
        self.sync.set_value(Sync {
            load: Some(action),
            ..Sync::default()
        });
        self.pump();
    }

    /// Whether everything here is also in the board's flash.
    pub(crate) fn all_saved(self) -> bool {
        self.sent.get() && self.saved.get()
    }
}

impl Screen {
    /// Puts `l` on the board and saves it there.
    pub(crate) async fn replace(self, ui: crate::state::Ui, l: Layout) -> Result<(), String> {
        // With another panel the board's own layout is read first.
        let read = move |_: &crate::state::Ui| self.layout.with_untracked(Option::is_some);
        ui.wait(REPLACE_SECS, read).await?;
        if !self.edit(|now| *now = l) {
            return Err("The layout doesn't fit this display.".into());
        }
        self.save();
        let saved =
            move |_: &crate::state::Ui| self.sent.get_untracked() && self.saved.get_untracked();
        ui.wait(REPLACE_SECS, saved).await
    }
}

/// Whether the board can show all of a layout.
pub(crate) fn fits(l: &Layout, w: u16, h: u16, color: bool) -> bool {
    Engine::new(w, h, color, l.clone()).layout() == l
}

pub(crate) fn state_text(s: DisplayState) -> (crate::view::Tone, &'static str, &'static str) {
    use crate::view::Tone;
    match s {
        DisplayState::Off => (Tone::Muted, "Off", "Choose your display."),
        DisplayState::NoPins => (
            Tone::Warn,
            "No pins for it",
            "The pins in use are for an I²C display, and this one is on SPI. Save its pins under Display and pins.",
        ),
        DisplayState::Running => (Tone::Good, "On", "Changes show on it at once."),
        DisplayState::Failed => (
            Tone::Bad,
            "Not answering",
            "Check the wiring, and the I²C address of an OLED.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bms_console::Reply;
    use bms_display::{Kind, Metric, defaults};

    /// A board that answers as the firmware does.
    struct Board {
        engine: Engine,
        saved: Layout,
    }

    impl Board {
        fn new() -> Self {
            let l = defaults::layout(284, 76, true, false);
            Self {
                engine: Engine::new(284, 76, true, l.clone()),
                saved: l,
            }
        }

        fn answer(&mut self, c: Command) -> Reply {
            // Over the wire, as text.
            match Command::parse(&c.to_line()).unwrap() {
                Command::ReadBlock(n) => self.block(n),
                Command::SetBlock(n, b) => {
                    assert!(self.engine.set_block(n.into(), b));
                    self.block(n)
                }
                Command::Layout(u) => {
                    if u.action == Some(LayoutAction::Revert) {
                        self.engine.load(self.saved.clone());
                    }
                    let theme = u.apply(&self.engine.layout().theme);
                    self.engine.set_theme(theme);
                    if let Some(n) = u.count {
                        self.engine.truncate(n.into());
                    }
                    if u.action == Some(LayoutAction::Save) {
                        self.saved = self.engine.layout().clone();
                    }
                    Reply::Layout(LayoutStatus {
                        theme,
                        count: self.engine.layout().blocks.len() as u8,
                        saved: self.engine.layout() == &self.saved,
                    })
                }
                other => panic!("{other:?}"),
            }
        }

        fn block(&self, n: u8) -> Reply {
            Reply::Block(n, self.engine.layout().blocks[usize::from(n)].clone())
        }
    }

    /// Runs until both agree; gives what was loaded and the commands it took.
    fn settle(s: &mut Sync, board: &mut Board, draft: &mut Option<Layout>) -> usize {
        for n in 0..100 {
            let Some(c) = s.next(draft.as_ref()) else {
                return n;
            };
            assert_eq!(s.next(draft.as_ref()), None, "waits for the answer");
            let line = board.answer(c).to_line();
            let loaded = match Reply::parse(line.trim()).unwrap() {
                Reply::Layout(l) => s.on_layout(&l),
                Reply::Block(n, b) => s.on_block(n, b),
                other => panic!("{other:?}"),
            };
            if loaded.is_some() {
                *draft = loaded;
            }
        }
        panic!("never settles");
    }

    #[test]
    fn reads_the_layout_block_by_block() {
        let (mut s, mut b, mut draft) = (Sync::default(), Board::new(), None);
        let n = settle(&mut s, &mut b, &mut draft);
        assert_eq!(draft.as_ref(), Some(&b.saved));
        assert_eq!(n, b.saved.blocks.len() + 1);
    }

    #[test]
    fn sends_only_what_changed() {
        let (mut s, mut b, mut draft) = (Sync::default(), Board::new(), None);
        settle(&mut s, &mut b, &mut draft);
        let l = draft.as_mut().unwrap();
        l.blocks[1].smooth = 7;
        assert!(!s.idle(l));
        assert_eq!(settle(&mut s, &mut b, &mut draft), 1);
        assert_eq!(b.engine.layout(), draft.as_ref().unwrap());

        // Removing the first block moves the others up.
        draft.as_mut().unwrap().blocks.remove(0);
        draft.as_mut().unwrap().theme.light = true;
        settle(&mut s, &mut b, &mut draft);
        assert_eq!(b.engine.layout(), draft.as_ref().unwrap());

        s.save = true;
        assert_eq!(settle(&mut s, &mut b, &mut draft), 1);
        assert_eq!(&b.saved, draft.as_ref().unwrap());
    }

    #[test]
    fn revert_reads_the_saved_layout_again() {
        let (mut s, mut b, mut draft) = (Sync::default(), Board::new(), None);
        settle(&mut s, &mut b, &mut draft);
        draft.as_mut().unwrap().blocks.clear();
        settle(&mut s, &mut b, &mut draft);
        assert!(b.engine.layout().blocks.is_empty());
        s = Sync {
            load: Some(LayoutAction::Revert),
            ..Sync::default()
        };
        settle(&mut s, &mut b, &mut draft);
        assert_eq!(draft.as_ref(), Some(&b.saved));
    }

    #[test]
    fn a_restarted_board_gets_the_edited_layout_again() {
        let (mut s, mut b, mut draft) = (Sync::default(), Board::new(), None);
        settle(&mut s, &mut b, &mut draft);
        draft.as_mut().unwrap().blocks[0].smooth = 7;
        settle(&mut s, &mut b, &mut draft);
        let edited = draft.clone();
        // It starts from its flash, where the edit never got.
        b.engine.load(b.saved.clone());
        s = Sync {
            keep: true,
            ..Sync::default()
        };
        settle(&mut s, &mut b, &mut draft);
        assert_eq!(draft, edited);
        assert_eq!(Some(b.engine.layout()), edited.as_ref());
    }

    #[test]
    fn a_refusal_rereads_and_a_missing_display_ends_it() {
        let (mut s, mut b, mut draft) = (Sync::default(), Board::new(), None);
        // The error was for something else on the page.
        assert!(!s.on_error());
        settle(&mut s, &mut b, &mut draft);
        draft.as_mut().unwrap().blocks[0].x = 1;
        assert!(matches!(
            s.next(draft.as_ref()),
            Some(Command::SetBlock(0, _))
        ));
        assert!(s.on_error());
        settle(&mut s, &mut b, &mut draft);
        assert_eq!(draft.as_ref(), Some(&b.saved));

        let mut s = Sync::default();
        assert!(s.next(None).is_some());
        assert!(s.on_error());
        assert_eq!(s.next(None), None);
    }

    #[test]
    fn ignores_answers_meant_for_another_page() {
        let (mut s, mut b, mut draft) = (Sync::default(), Board::new(), None);
        settle(&mut s, &mut b, &mut draft);
        assert_eq!(s.on_block(3, Block::default()), None);
        draft.as_mut().unwrap().blocks[0].x = 1;
        assert!(s.next(draft.as_ref()).is_some());
        assert_eq!(s.on_block(3, Block::default()), None);
        assert!(s.sent.is_some());
    }

    #[test]
    fn refuses_layouts_the_board_would() {
        let mut l = defaults::layout(284, 76, true, false);
        assert!(fits(&l, 284, 76, true));
        l.blocks[0].x = 71;
        assert!(!fits(&l, 284, 76, true));
        // One more graph than the board has room to record.
        l.blocks.clear();
        for m in Metric::ALL.into_iter().take(5) {
            let _ = l.blocks.push(Block {
                kind: Kind::Graph,
                metric: m,
                ..Block::default()
            });
        }
        assert!(!fits(&l, 284, 76, true));
        l.blocks.pop();
        assert!(fits(&l, 284, 76, true));
    }
}
