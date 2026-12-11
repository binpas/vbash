// SPDX-License-Identifier: GPL-3.0-only

//! The module library: search, then modules by category and program family. Click or press Enter from search to
//! add a module; when docked, entries can also be dragged directly onto the board.

use std::{cell::{Cell, RefCell}, collections::BTreeMap, rc::Rc};

use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, prelude::*, px, AnyElement, App, Context, Div, Entity, EntityId, Hsla, SharedString, Stateful,
    Subscription, Window};
use gpui_kit::base::ObservedElement;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
    ActiveTheme, Icon, Sizable,
};
use vbash_core::{def::{Category, Family}, patch::Edit};
use vbash_engine::registry::Entry;

use super::{controls::dim, palette, patch_view::{program_widths, ModuleDrag}, window::MainWindow};
use crate::session::Command;

/// The library's bit in the collapsed set for the program families; categories use their own index.
const PROGRAMS_BIT: u16 = 14;
const BROKEN_BIT: u16 = 15;

/// Presentation state shared by the docked and floating libraries.
#[derive(Clone, Default)]
pub(super) struct LibraryState {
    collapsed: Rc<Cell<u16>>,
    /// The kind under the pointer, for the inspector.
    pub pointed: Rc<RefCell<Option<String>>>,
}

pub(super) struct ModuleLibrary {
    state: LibraryState,
    main: MainWindow,
    owner: EntityId,
    search: Entity<InputState>,
    /// What Enter in the search field adds: the first match of the last render.
    first: Rc<RefCell<Option<Command>>>,
    /// The keys of the rows the last render put on screen.
    shown: RefCell<Vec<String>>,
    _subscription: Subscription,
}

/// One library entry: a coloured dot and a name, highlighted under the pointer.
fn row(id: String, color: Hsla, name: String, extra: Option<String>, cx: &gpui_kit::App) -> ObservedElement<Stateful<Div>> {
    let theme = cx.theme();
    div().id(SharedString::from(id)).test_support().flex().items_center().gap_2().px_2().py_1().rounded_sm()
        .hover(|style| style.bg(theme.accent))
        .child(div().size(px(8.)).flex_none().rounded_full().bg(color))
        .child(div().flex_1().min_w_0().truncate().text_sm().child(name))
        .children(extra.map(|extra| div().text_xs().text_color(theme.muted_foreground).child(extra)))
}

impl ModuleLibrary {
    pub fn new<V: 'static>(state: LibraryState, main: MainWindow, window: &mut Window, cx: &mut Context<V>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search modules").clean_on_escape());
        let first: Rc<RefCell<Option<Command>>> = Rc::default();
        let add = first.clone();
        let target = main.clone();
        let subscription = cx.subscribe_in(&search, window, move |_, search, event: &InputEvent, window, cx| {
            match event {
                InputEvent::PressEnter { .. } => {
                    let Some(cmd) = add.borrow_mut().take() else { return };
                    search.update(cx, |search, cx| search.set_value("", window, cx));
                    // `subscribe_in` has the library's owner borrowed, which can be the main view.
                    target.defer_send(cmd, cx);
                }
                InputEvent::Change => cx.notify(),
                _ => (),
            }
        });
        Self { state, main, owner: cx.entity_id(), search, first, shown: RefCell::default(), _subscription: subscription }
    }

    /// Puts the cursor in the search field.
    pub fn focus_search(&self, window: &mut Window, cx: &mut gpui_kit::App) {
        self.search.update(cx, |search, cx| search.focus(window, cx));
    }

    pub fn render(&self, entries: &BTreeMap<String, Entry>, docked: bool, cx: &App) -> AnyElement {
        let query = self.search.read(cx).value().trim().to_lowercase();
        self.shown.borrow_mut().clear();
        let mut counts = [0; Family::ALL.len()];
        for family in entries.values().filter_map(|entry| entry.def.as_ref()?.family) {
            counts[family as usize] += 1;
        }
        let families = Family::ALL.into_iter().zip(counts).filter(|(_, count)| *count > 0);
        let widths = docked.then(|| program_widths(entries));
        let width = |family: Family| widths.as_ref().and_then(|widths| widths[family as usize]);
        let search = div().id("module-search").test_support()
            .child(Input::new(&self.search).small().cleanable(true).prefix(Icon::new(IconName::Search).small()));
        let list = if query.is_empty() {
            *self.first.borrow_mut() = None;
            let groups = Category::ALL.into_iter().enumerate().filter_map(|(bit, category)| {
                let members: Vec<_> = entries.iter()
                    .filter(|(_, e)| e.def.as_ref().is_some_and(|d| d.category == category && d.family.is_none())).collect();
                (!members.is_empty()).then(|| {
                    let items = members.iter().map(|(key, entry)| self.module(key, entry, docked, cx)).collect();
                    self.group(category.id(), category.label(), bit as u16, items, cx)
                })
            }).collect::<Vec<_>>();
            let programs: Vec<_> = families.map(|(family, count)| self.family(family, count, width(family), cx)).collect();
            let programs = (!programs.is_empty()).then(|| self.group("programs", "Programs", PROGRAMS_BIT, programs, cx));
            let broken: Vec<_> = entries.iter().filter(|(_, e)| e.def.is_none()).collect();
            let broken = (!broken.is_empty()).then(|| {
                let items = broken.iter().map(|(key, entry)| self.module(key, entry, docked, cx)).collect();
                self.group("broken", "Not loaded", BROKEN_BIT, items, cx)
            });
            div().flex().flex_col().gap_1().children(groups).children(programs).children(broken).into_any_element()
        } else {
            let matches = |name: &str| name.to_lowercase().contains(&query);
            let modules: Vec<_> = entries.iter().filter(|(key, e)| match &e.def {
                Some(def) => def.family.is_none() && (matches(&def.name) || matches(key)),
                None => matches(key),
            }).collect();
            let found: Vec<_> = families.filter(|(f, _)| matches(f.label())).collect();
            *self.first.borrow_mut() = modules.iter().find_map(|(_, e)| e.def.as_ref().filter(|_| e.error.is_none()))
                .map(|def| Command::Edit(Edit::Add { kind: def.clone(), position: None }))
                .or_else(|| found.first().map(|&(family, _)| Command::AddProgram { family, position: None }));
            let empty = modules.is_empty() && found.is_empty();
            div().flex().flex_col().gap_0p5()
                .children(modules.iter().map(|(key, entry)| self.module(key, entry, docked, cx)))
                .children(found.iter().map(|&(family, count)| self.family(family, count, width(family), cx)))
                .when(empty, |list| list.child(div().px_2().child(dim("No module matches.", cx))))
                .when(!empty, |list| list.child(div().px_2().pt_1().child(dim("Enter adds the first.", cx))))
                .into_any_element()
        };
        let body = div().flex().flex_col().gap_2().child(search)
            .when(!docked, |body| body.child(div().px_1().child(dim("Click or search + Enter to add. Dock the library to drag.", cx))))
            .child(list).into_any_element();
        // GPUI reports hover changes only from painted rows, so a row that left the list cannot clear its own entry.
        let mut pointed = self.state.pointed.borrow_mut();
        if pointed.as_ref().is_some_and(|key| !self.shown.borrow().contains(key)) { *pointed = None; }
        body
    }

    /// A category: a header that collapses it, and its entries.
    fn group(&self, id: &str, label: &str, bit: u16, items: Vec<AnyElement>, cx: &App) -> AnyElement {
        let bit = 1 << bit;
        let expanded = self.state.collapsed.get() & bit == 0;
        if !expanded {
            // The items were just built by `module` and `family`; a collapsed group does not show them.
            let mut shown = self.shown.borrow_mut();
            let keep = shown.len() - items.len();
            shown.truncate(keep);
        }
        let collapsed = self.state.collapsed.clone();
        let owner = self.owner;
        let theme = cx.theme();
        let header = div().id(SharedString::from(format!("module-category-{id}"))).test_support()
            .flex().items_center().gap_1().px_1().pt_2().pb_0p5().rounded_sm().cursor_pointer()
            .text_xs().font_weight(gpui_kit::FontWeight::SEMIBOLD).text_color(theme.muted_foreground)
            .hover(|style| style.text_color(theme.foreground))
            .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall())
            .child(label.to_uppercase())
            .on_click(move |_, _, cx| {
                collapsed.set(collapsed.get() ^ bit);
                cx.notify(owner);
            });
        div().flex().flex_col().child(header)
            .when(expanded, |group| group.child(div().flex().flex_col().gap_0p5().children(items)))
            .into_any_element()
    }

    /// Shows `key` in the inspector while the pointer is on the entry.
    fn point(&self, key: String) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        let pointed = self.state.pointed.clone();
        let main = self.main.entity_id();
        move |inside, _, cx| {
            let mut pointed = pointed.borrow_mut();
            if *inside && pointed.as_ref() != Some(&key) {
                *pointed = Some(key.clone());
                cx.notify(main);
            } else if !*inside && pointed.as_ref() == Some(&key) {
                *pointed = None;
                cx.notify(main);
            }
        }
    }

    fn module(&self, key: &str, entry: &Entry, docked: bool, cx: &App) -> AnyElement {
        self.shown.borrow_mut().push(key.to_owned());
        let theme = cx.theme();
        let (name, color) = match &entry.def {
            Some(def) if entry.error.is_none() => (def.name.clone(), palette::category(def.category)),
            Some(def) => (def.name.clone(), theme.danger),
            None => (key.to_owned(), theme.danger),
        };
        let item = row(format!("module-library-{key}"), color, name, None, cx).on_hover(self.point(key.to_owned()));
        match (&entry.def, &entry.error) {
            (_, Some(error)) => {
                let error = SharedString::from(error.clone());
                item.text_color(cx.theme().danger).tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx)).into_any_element()
            }
            (Some(def), None) => {
                let add = def.clone();
                let main = self.main.clone();
                item.when(docked, |item| item.cursor_grab()
                        .on_drag(ModuleDrag::New(def.clone()), |drag, _, _, cx| cx.new(|_| drag.clone())))
                    .when(!docked, |item| item.cursor_pointer())
                    .on_click(move |_, window, cx| {
                        main.send(Command::Edit(Edit::Add { kind: add.clone(), position: None }), window, cx);
                    })
                    .into_any_element()
            }
            (None, None) => item.into_any_element(),
        }
    }

    /// A program family: dragging or clicking adds a random program of it.
    fn family(&self, family: Family, count: usize, width: Option<gpui_kit::Pixels>, cx: &App) -> AnyElement {
        self.shown.borrow_mut().push(format!("family:{}", family.id()));
        let color = palette::orange(cx.theme());
        let main = self.main.clone();
        row(format!("module-library-family-{}", family.id()), color, family.label().to_owned(), Some(count.to_string()), cx)
            .on_hover(self.point(format!("family:{}", family.id())))
            .when_some(width, |item, width| item.cursor_grab()
                .on_drag(ModuleDrag::Program(family, width), |drag, _, _, cx| cx.new(|_| drag.clone())))
            .when(width.is_none(), |item| item.cursor_pointer())
            .on_click(move |_, window, cx| main.send(Command::AddProgram { family, position: None }, window, cx))
            .into_any_element()
    }
}
