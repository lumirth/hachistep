use gpui_kit::{
    base::{
        actions::{Cancel, SelectLeft, SelectRight},
        GlobalState,
    },
    component::{
        button::{Button, ButtonVariants},
        h_flex,
        menu::{PopupMenu, PopupMenuItem},
        ActiveTheme, Selectable, Sizable,
    },
    prelude::*,
    *,
};
use std::{cell::Cell, rc::Rc};

const CONTEXT: &str = "HachistepMenuBar";

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Cancel, Some(CONTEXT)),
        KeyBinding::new("left", SelectLeft, Some(CONTEXT)),
        KeyBinding::new("right", SelectRight, Some(CONTEXT)),
    ]);
}

/// Compute safe dropdown `(max_width, max_height)` strictly below `bar_bottom`.
pub(crate) fn dropdown_bounds(viewport: Size<Pixels>, bar_bottom: Pixels) -> (Pixels, Pixels) {
    let max_w = (viewport.width - px(8.)).clamp(px(140.), px(260.));
    let max_h = (viewport.height - bar_bottom - px(6.)).max(px(72.));
    (max_w, max_h)
}

/// Clamp dropdown left X so menus stay within the window without shifting Y upward.
pub(crate) fn dropdown_origin(
    trigger: Bounds<Pixels>,
    viewport: Size<Pixels>,
    max_w: Pixels,
) -> Point<Pixels> {
    let min_x = px(4.);
    let max_x = (viewport.width - max_w - px(4.)).max(min_x);
    let x = trigger.left().clamp(min_x, max_x);
    let y = trigger.bottom() + px(2.);
    point(x, y)
}

fn populate_menu(
    mut menu: PopupMenu,
    items: &[OwnedMenuItem],
    action_context: Option<FocusHandle>,
    max_w: Pixels,
    max_h: Pixels,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    if let Some(context) = action_context.clone() {
        menu = menu.action_context(context);
    }
    for item in items {
        match item {
            OwnedMenuItem::Action {
                name,
                action,
                checked,
                disabled,
                ..
            } => {
                menu = menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(*checked)
                        .disabled(*disabled)
                        .action(action.boxed_clone()),
                );
            }
            OwnedMenuItem::Separator => {
                menu = menu.separator();
            }
            OwnedMenuItem::Submenu(submenu) => {
                if submenu.disabled || submenu.items.is_empty() {
                    menu = menu.item(PopupMenuItem::new(submenu.name.clone()).disabled(true));
                } else {
                    let sub_items = submenu.items.clone();
                    let sub_context = action_context.clone();
                    menu =
                        menu.submenu(submenu.name.clone(), window, cx, move |sub, window, cx| {
                            populate_menu(
                                sub,
                                &sub_items,
                                sub_context.clone(),
                                max_w,
                                max_h,
                                window,
                                cx,
                            )
                        });
                }
            }
            OwnedMenuItem::SystemMenu(_) => {}
        }
    }
    menu.scrollable(true).max_w(max_w).max_h(max_h)
}

pub(crate) struct MenuBar {
    menus: Vec<Entity<MenuButton>>,
    selected_index: Option<usize>,
    action_context: Option<FocusHandle>,
}

impl MenuBar {
    pub fn new(cx: &mut App) -> Entity<Self> {
        cx.new(Self::build)
    }

    pub fn build(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            menus: Vec::new(),
            selected_index: None,
            action_context: None,
        };
        this.reload(cx);
        this
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let bar = cx.entity();
        let menus: Vec<OwnedMenu> = GlobalState::global(cx).app_menus().to_vec();
        self.menus = menus
            .iter()
            .enumerate()
            .map(|(ix, menu)| MenuButton::new(ix, menu, bar.clone(), cx))
            .collect();
        self.selected_index = None;
        self.action_context = None;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn menu_names(&self, cx: &App) -> Vec<String> {
        self.menus
            .iter()
            .map(|button| button.read(cx).name.to_string())
            .collect()
    }

    fn on_move_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.selected_index else {
            return;
        };
        let next = if selected == 0 {
            self.menus.len().saturating_sub(1)
        } else {
            selected - 1
        };
        self.set_selected_index(Some(next), window, cx);
    }

    fn on_move_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.selected_index else {
            return;
        };
        let next = if selected + 1 >= self.menus.len() {
            0
        } else {
            selected + 1
        };
        self.set_selected_index(Some(next), window, cx);
    }

    fn on_cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.set_selected_index(None, window, cx);
    }

    fn set_selected_index(
        &mut self,
        ix: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_index.is_none() && ix.is_some() {
            self.action_context = window.focused(cx);
        } else if ix.is_none() {
            if let Some(context) = self.action_context.as_ref() {
                context.focus(window, cx);
            }
            self.action_context = None;
        }
        if self.selected_index != ix {
            for menu in &self.menus {
                menu.update(cx, |button, _| {
                    button.popup = None;
                    button._subscription = None;
                });
            }
        }
        self.selected_index = ix;
        cx.notify();
    }

    fn has_open(&self) -> bool {
        self.selected_index.is_some()
    }
}

impl Render for MenuBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("hachistep-menu-bar")
            .role(Role::MenuBar)
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::on_move_left))
            .on_action(cx.listener(Self::on_move_right))
            .on_action(cx.listener(Self::on_cancel))
            .size_full()
            .px_1()
            .gap_x_0p5()
            .items_center()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .overflow_x_scroll()
            .children(self.menus.clone())
    }
}

struct MenuButton {
    bar: Entity<MenuBar>,
    ix: usize,
    name: SharedString,
    menu: OwnedMenu,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    popup: Option<(Entity<PopupMenu>, Size<Pixels>)>,
    _subscription: Option<Subscription>,
}

impl MenuButton {
    fn new(ix: usize, menu: &OwnedMenu, bar: Entity<MenuBar>, cx: &mut App) -> Entity<Self> {
        cx.new(|_| Self {
            bar,
            ix,
            name: menu.name.clone(),
            menu: menu.clone(),
            bounds: Rc::new(Cell::new(Bounds::default())),
            popup: None,
            _subscription: None,
        })
    }

    fn is_open(&self, cx: &App) -> bool {
        self.bar.read(cx).selected_index == Some(self.ix)
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = (!self.is_open(cx)).then_some(self.ix);
        self.bar
            .update(cx, |bar, cx| bar.set_selected_index(next, window, cx));
    }

    fn handle_hover(&mut self, hovered: &bool, window: &mut Window, cx: &mut Context<Self>) {
        if *hovered && self.bar.read(cx).has_open() && !self.is_open(cx) {
            self.bar.update(cx, |bar, cx| {
                bar.set_selected_index(Some(self.ix), window, cx)
            });
        }
    }

    fn handle_dismiss(
        &mut self,
        _: &Entity<PopupMenu>,
        _: &DismissEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._subscription = None;
        self.popup = None;
        self.bar
            .update(cx, |bar, cx| bar.set_selected_index(None, window, cx));
    }

    fn build_popup(
        &mut self,
        max_w: Pixels,
        max_h: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<PopupMenu> {
        let viewport = window.viewport_size();
        let rebuild = self
            .popup
            .as_ref()
            .is_none_or(|(_, built_for)| *built_for != viewport);
        let popup = if rebuild {
            let items = self.menu.items.clone();
            let context = self.bar.read(cx).action_context.clone();
            let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
                populate_menu(menu, &items, context.clone(), max_w, max_h, window, cx)
            });
            self._subscription = Some(cx.subscribe_in(&menu, window, Self::handle_dismiss));
            self.popup = Some((menu.clone(), viewport));
            menu
        } else {
            self.popup.as_ref().unwrap().0.clone()
        };
        let focus = popup.read(cx).focus_handle(cx);
        if !focus.contains_focused(window, cx) {
            focus.focus(window, cx);
        }
        popup
    }
}

impl Render for MenuButton {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.is_open(cx);
        let bounds_cell = self.bounds.clone();
        let viewport = window.viewport_size();
        let trigger = self.bounds.get();
        let bar_bottom = if trigger.size.height > px(0.) {
            trigger.bottom() + px(2.)
        } else {
            crate::theme::player_chrome(window.rem_size(), false)
        };
        let (max_w, max_h) = dropdown_bounds(viewport, bar_bottom);
        let origin = if trigger.size.height > px(0.) {
            dropdown_origin(trigger, viewport, max_w)
        } else {
            point(px(4.), bar_bottom)
        };

        div()
            .id(("menu-button", self.ix))
            .relative()
            .child(
                canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(
                Button::new(("menu-trigger", self.ix))
                    .small()
                    .py_0p5()
                    .compact()
                    .ghost()
                    .label(self.name.clone())
                    .selected(open)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            this.toggle(window, cx);
                        }),
                    )
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        if !matches!(event, ClickEvent::Mouse(_)) {
                            this.toggle(window, cx);
                        }
                    })),
            )
            .on_hover(cx.listener(Self::handle_hover))
            .when(open, |this| {
                let popup = self.build_popup(max_w, max_h, window, cx);
                this.child(deferred(
                    anchored()
                        .position(origin)
                        .anchor(Anchor::TopLeft)
                        .child(div().occlude().child(popup)),
                ))
            })
    }
}
