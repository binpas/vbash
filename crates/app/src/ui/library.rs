// SPDX-License-Identifier: GPL-3.0-only

//! The module library: a search field, then the modules by category and the program families. Click an entry, or drag
//! it onto the board, to add it; Enter in the search field adds the first match.

use std::{cell::{Cell, RefCell}, rc::Rc, sync::Arc};

use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, Hsla, SharedString, Stateful, Div, Subscription, Window};
use gpui_kit::base::ObservedElement;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
    ActiveTheme, Icon, Sizable,
};
use vbash_core::{def::{Category, Family, ModuleDef}, patch::Edit};
use vbash_engine::registry::Entry;

use super::{controls::{dim, Owner}, palette, patch_view::ModuleDrag};
use crate::session::{Command, Session};

/// The library's bit in the collapsed set for the program families; categories use their own index.
const PROGRAMS_BIT: u16 = 14;
const BROKEN_BIT: u16 = 15;

pub(super) struct ModuleLibrary {
    /// Collapsed groups, one bit each.
    collapsed: Rc<Cell<u16>>,
    /// The module kind under the pointer, for the inspector.
    pointed: Rc<RefCell<Option<String>>>,
    search: Entity<InputState>,
    /// What Enter in the search field adds: the first match of the last render.
    first: Rc<RefCell<Option<Command>>>,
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
    /// `pointed` is shared with the window: the kind the inspector describes while the pointer is on an entry.
    pub fn new<V: Owner>(pointed: Rc<RefCell<Option<String>>>, window: &mut Window, cx: &mut Context<V>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search modules").clean_on_escape());
        let first: Rc<RefCell<Option<Command>>> = Rc::default();
        let add = first.clone();
        let subscription = cx.subscribe_in(&search, window, move |this: &mut V, search, event: &InputEvent, window, cx| {
            match event {
                InputEvent::PressEnter { .. } => {
                    let Some(cmd) = add.borrow_mut().take() else { return };
                    search.update(cx, |search, cx| search.set_value("", window, cx));
                    this.send(cmd, window, cx);
                }
                InputEvent::Change => cx.notify(),
                _ => (),
            }
        });
        Self { collapsed: Rc::default(), pointed, search, first, _subscription: subscription }
    }

    /// Puts the cursor in the search field.
    pub fn focus_search(&self, window: &mut Window, cx: &mut gpui_kit::App) {
        self.search.update(cx, |search, cx| search.focus(window, cx));
    }

    pub fn render<V: Owner>(&self, session: &Session, cx: &mut Context<V>) -> AnyElement {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let entries = &session.registry.entries;
        let families: Vec<_> = Family::ALL.into_iter().map(|f| (f, session.registry.family(f).len())).filter(|(_, n)| *n > 0).collect();
        let search = div().id("module-search").test_support()
            .child(Input::new(&self.search).small().cleanable(true).prefix(Icon::new(IconName::Search).small()));
        let list = if query.is_empty() {
            *self.first.borrow_mut() = None;
            let groups = Category::ALL.into_iter().enumerate().filter_map(|(bit, category)| {
                let members: Vec<_> = entries.iter()
                    .filter(|(_, e)| e.def.as_ref().is_some_and(|d| d.category == category && d.family.is_none())).collect();
                (!members.is_empty()).then(|| {
                    let items = members.iter().map(|(key, entry)| self.module(key, entry, cx)).collect();
                    self.group(category.id(), category.label(), bit as u16, items, cx)
                })
            }).collect::<Vec<_>>();
            let programs = (!families.is_empty()).then(|| {
                let items = families.iter().map(|&(family, count)| self.family(family, count, cx)).collect();
                self.group("programs", "Programs", PROGRAMS_BIT, items, cx)
            });
            let broken: Vec<_> = entries.iter().filter(|(_, e)| e.def.is_none()).collect();
            let broken = (!broken.is_empty()).then(|| {
                let items = broken.iter().map(|(key, entry)| self.module(key, entry, cx)).collect();
                self.group("broken", "Not loaded", BROKEN_BIT, items, cx)
            });
            div().flex().flex_col().gap_1().children(groups).children(programs).children(broken).into_any_element()
        } else {
            let matches = |name: &str| name.to_lowercase().contains(&query);
            let modules: Vec<_> = entries.iter().filter(|(key, e)| match &e.def {
                Some(def) => def.family.is_none() && (matches(&def.name) || matches(key)),
                None => matches(key),
            }).collect();
            let found: Vec<_> = families.iter().filter(|(f, _)| matches(f.label())).collect();
            *self.first.borrow_mut() = modules.iter().find_map(|(_, e)| e.def.as_ref().filter(|_| e.error.is_none()))
                .map(|def| Command::Edit(Edit::Add { kind: def.clone(), position: None }))
                .or_else(|| found.first().map(|&&(family, _)| Command::AddProgram { family, position: None }));
            let empty = modules.is_empty() && found.is_empty();
            div().flex().flex_col().gap_0p5()
                .children(modules.iter().map(|(key, entry)| self.module(key, entry, cx)))
                .children(found.iter().map(|&&(family, count)| self.family(family, count, cx)))
                .when(empty, |list| list.child(div().px_2().child(dim("No module matches.", cx))))
                .when(!empty, |list| list.child(div().px_2().pt_1().child(dim("Enter adds the first.", cx))))
                .into_any_element()
        };
        div().flex().flex_col().gap_2().child(search).child(list).into_any_element()
    }

    /// A category: a header that collapses it, and its entries.
    fn group<V: Owner>(&self, id: &str, label: &str, bit: u16, items: Vec<AnyElement>, cx: &mut Context<V>) -> AnyElement {
        let bit = 1 << bit;
        let expanded = self.collapsed.get() & bit == 0;
        let collapsed = self.collapsed.clone();
        let theme = cx.theme();
        let header = div().id(SharedString::from(format!("module-category-{id}"))).test_support()
            .flex().items_center().gap_1().px_1().pt_2().pb_0p5().rounded_sm().cursor_pointer()
            .text_xs().font_weight(gpui_kit::FontWeight::SEMIBOLD).text_color(theme.muted_foreground)
            .hover(|style| style.text_color(theme.foreground))
            .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall())
            .child(label.to_uppercase())
            .on_click(cx.listener(move |_: &mut V, _: &ClickEvent, _, cx| {
                collapsed.set(collapsed.get() ^ bit);
                cx.notify();
            }));
        div().flex().flex_col().child(header)
            .when(expanded, |group| group.child(div().flex().flex_col().gap_0p5().children(items)))
            .into_any_element()
    }

    /// Shows `key` in the inspector while the pointer is on the entry.
    fn point<V: Owner>(&self, key: String, cx: &mut Context<V>) -> impl Fn(&bool, &mut Window, &mut gpui_kit::App) + 'static {
        let pointed = self.pointed.clone();
        cx.listener(move |_: &mut V, inside: &bool, _, cx| {
            let mut pointed = pointed.borrow_mut();
            if *inside && pointed.as_ref() != Some(&key) {
                *pointed = Some(key.clone());
                cx.notify();
            } else if !*inside && pointed.as_ref() == Some(&key) {
                *pointed = None;
                cx.notify();
            }
        })
    }

    fn module<V: Owner>(&self, key: &str, entry: &Entry, cx: &mut Context<V>) -> AnyElement {
        let theme = cx.theme();
        let (name, color) = match &entry.def {
            Some(def) if entry.error.is_none() => (def.name.clone(), palette::category(def.category)),
            Some(def) => (def.name.clone(), theme.danger),
            None => (key.to_owned(), theme.danger),
        };
        let item = row(format!("module-library-{key}"), color, name, None, cx).on_hover(self.point(key.to_owned(), cx));
        match (&entry.def, &entry.error) {
            (_, Some(error)) => {
                let error = SharedString::from(error.clone());
                item.text_color(cx.theme().danger).tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx)).into_any_element()
            }
            (Some(def), None) => {
                let add: Arc<ModuleDef> = def.clone();
                item.cursor_grab()
                    .on_drag(ModuleDrag::New(def.clone()), |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                        this.send(Command::Edit(Edit::Add { kind: add.clone(), position: None }), window, cx);
                    }))
                    .into_any_element()
            }
            (None, None) => item.into_any_element(),
        }
    }

    /// A program family: dragging or clicking adds a random program of it.
    fn family<V: Owner>(&self, family: Family, count: usize, cx: &mut Context<V>) -> AnyElement {
        let color = palette::orange(cx.theme());
        row(format!("module-library-family-{}", family.id()), color, family.label().to_owned(), Some(count.to_string()), cx)
            .on_hover(self.point(format!("family:{}", family.id()), cx))
            .cursor_grab()
            .on_drag(ModuleDrag::Program(family), |drag, _, _, cx| cx.new(|_| drag.clone()))
            .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                this.send(Command::AddProgram { family, position: None }, window, cx);
            }))
            .into_any_element()
    }
}
