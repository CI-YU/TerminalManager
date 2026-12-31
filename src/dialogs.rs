//! 對話框：主機、認證、主密碼、資料夾、設定與刪除確認。

use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    assets::IconName,
    base::{input::{InputEvent, InputState}, slider::{SliderEvent, SliderState}},
    component::{
        ActiveTheme, Disableable, Icon, Sizable, StyledExt, WindowExt,
        button::{Button, ButtonVariant, ButtonVariants},
        dialog::DialogButtonProps,
        h_flex,
        input::Input,
        menu::{DropdownMenu, PopupMenuItem},
        notification::Notification,
        slider::Slider,
        switch::Switch,
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};

use crate::{
    app::Workspace,
    ime,
    model::*,
    settings::*,
    shared::{Shared, rgb_hsla},
    store::VaultState,
};

/// 對話框中的表單。
pub trait Form: Render + Sized {
    /// 確定按鈕的文字；`None` 表示只有「關閉」。
    fn ok_text(&self) -> Option<&'static str>;
    /// 回傳 `true` 時關閉對話框。
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool;
    fn cancel(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    fn first_input(&self) -> Option<Entity<InputState>>;
}

pub fn show<F: Form>(
    title: impl Into<SharedString>,
    width: f32,
    form: Entity<F>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = title.into();
    let focused = Rc::new(Cell::new(false));
    window.open_dialog(cx, move |dialog, window, cx| {
        if !focused.replace(true)
            && let Some(input) = form.read(cx).first_input()
        {
            window.defer(cx, move |window, cx| input.update(cx, |i, cx| i.focus(window, cx)));
        }
        let ok_text = form.read(cx).ok_text();
        let cancel = {
            let form = form.clone();
            move |window: &mut Window, cx: &mut App| form.update(cx, |f, cx| f.cancel(window, cx))
        };
        let cancel_button = cancel.clone();
        let (submit, submit_button) = (form.clone(), form.clone());
        let footer = h_flex()
            .justify_end()
            .gap_2()
            .child(
                Button::new("dialog-cancel")
                    .label(if ok_text.is_some() { "取消" } else { "關閉" })
                    .on_click(move |_, window, cx| {
                        cancel_button(window, cx);
                        window.close_dialog(cx);
                    }),
            )
            .children(ok_text.map(|text| {
                Button::new("dialog-ok").primary().label(text).on_click(move |_, window, cx| {
                    if submit_button.update(cx, |f, cx| f.submit(window, cx)) {
                        window.close_dialog(cx);
                    }
                })
            }));
        dialog
            .title(title.clone())
            .w(px(width) * (cx.theme().font_size / px(16.0)))
            .overlay_closable(false)
            .close_button(false)
            .child(form.clone())
            .footer(footer)
            .on_ok(move |_, window, cx| submit.update(cx, |f, cx| f.submit(window, cx)))
            .on_cancel(move |_, window, cx| {
                cancel(window, cx);
                true
            })
    });
}

/// 需要使用者確認的動作。
pub fn confirm(
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    ok: &'static str,
    danger: bool,
    action: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, message, action) = (title.into(), message.into(), Rc::new(action));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let action = action.clone();
        let variant = if danger { ButtonVariant::Danger } else { ButtonVariant::Primary };
        dialog
            .confirm()
            .title(title.clone())
            .description(message.clone())
            .button_props(
                DialogButtonProps::default()
                    .ok_text(ok)
                    .ok_variant(variant)
                    .cancel_text("取消")
                    .on_ok(move |_, window, cx| {
                        action(window, cx);
                        true
                    }),
            )
    });
}

pub fn notify_error(message: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    window.push_notification(Notification::error(message), cx);
}

// ---- 共用的欄位 ----

fn text_input(value: &str, hint: &str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    let (value, hint) = (value.to_owned(), hint.to_owned());
    cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(value))
}

/// 密碼欄位：取得焦點時關閉輸入法。
fn password_input(hint: &str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    let hint = hint.to_owned();
    let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint).masked(true));
    window
        .subscribe(&input, cx, |_, event: &InputEvent, window, cx| match event {
            // 前一個元件失去焦點時會還原輸入法，所以等它處理完再關閉。
            InputEvent::Focus => window.defer(cx, |window, _| ime::set_password_input(window, true)),
            InputEvent::Blur => ime::set_password_input(window, false),
            _ => {},
        })
        .detach();
    input
}

fn field(label: &'static str, control: impl IntoElement) -> Div {
    v_flex().gap_1().child(div().text_sm().font_medium().child(label)).child(control)
}

fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground).child(text.into())
}

fn warning(text: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .gap_1p5()
        .items_start()
        .text_xs()
        .text_color(cx.theme().warning)
        .child(Icon::new(IconName::TriangleAlert).xsmall().mt_0p5())
        .child(div().flex_1().child(text.into()))
}

fn error_line(error: &Option<String>, cx: &App) -> Option<Div> {
    let color = if cx.theme().is_dark() { rgb_hsla(0xff8a80) } else { cx.theme().danger };
    error.as_ref().map(|e| {
        h_flex()
            .gap_1p5()
            .items_start()
            .text_sm()
            .text_color(color)
            .child(Icon::new(IconName::CircleAlert).small().mt_0p5())
            .child(div().flex_1().child(e.clone()))
    })
}

type Pick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

fn dropdown(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    options: Vec<SharedString>,
    selected: Option<usize>,
    pick: Pick,
) -> impl IntoElement {
    Button::new(id)
        .outline()
        .w_full()
        .justify_between()
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu(move |menu, _, _| {
            let menu = menu.scrollable(true).max_h(px(320.0));
            options.iter().enumerate().fold(menu, |menu, (i, label)| {
                let pick = pick.clone();
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(selected == Some(i))
                        .on_click(move |_, window, cx| pick(i, window, cx)),
                )
            })
        })
}

/// 讓下拉選單的選擇更新表單。
fn picker<F: 'static>(
    cx: &Context<F>,
    f: impl Fn(&mut F, usize, &mut Window, &mut Context<F>) + 'static,
) -> Pick {
    let form = cx.entity();
    Rc::new(move |i, window, cx| {
        form.update(cx, |form, cx| {
            f(form, i, window, cx);
            cx.notify();
        })
    })
}

// ---- 主機 ----

struct ForwardRow {
    kind: ForwardKind,
    bind: Entity<InputState>,
    port: Entity<InputState>,
    target: Entity<InputState>,
    target_port: Entity<InputState>,
}

pub struct HostForm {
    shared: Entity<Shared>,
    workspace: WeakEntity<Workspace>,
    original: Option<Host>,
    kind: HostKind,
    name: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    shell: Entity<InputState>,
    folder: Entity<InputState>,
    credential: Option<String>,
    jump: Option<String>,
    color: Option<LabelColor>,
    forwards: Vec<ForwardRow>,
    error: Option<String>,
}

impl HostForm {
    pub fn open(
        original: Option<Host>,
        folder: &str,
        shared: &Entity<Shared>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let title = if original.is_some() { "編輯主機" } else { "新增主機" };
        let start = original.clone().unwrap_or_else(|| {
            // 只有一組認證時自動選取。
            let credentials = &shared.read(cx).store.data.credentials;
            Host {
                port: 22,
                folder: folder.to_owned(),
                credential: (credentials.len() == 1).then(|| credentials[0].name.clone()),
                ..Default::default()
            }
        });
        let shared = shared.clone();
        let form = cx.new(|cx| {
            cx.observe(&shared, |_, _, cx| cx.notify()).detach();
            let forwards = start.forwards.iter().map(|f| ForwardRow::new(f, window, cx)).collect();
            Self {
                name: text_input(&start.name, "例如：正式環境 web-01", window, cx),
                host: text_input(&start.host, "網域名稱或 IP 位址", window, cx),
                port: text_input(&start.port.to_string(), "22", window, cx),
                shell: text_input(
                    start.shell.as_deref().unwrap_or_default(),
                    "留空使用預設 shell",
                    window,
                    cx,
                ),
                folder: text_input(&start.folder, "留空放在根目錄，例如：公司/測試機", window, cx),
                kind: start.kind,
                credential: start.credential,
                jump: start.jump,
                color: start.color,
                forwards,
                error: None,
                shared,
                workspace,
                original,
            }
        });
        show(title, 560.0, form, window, cx);
    }

    fn build(&self, cx: &App) -> Result<Host, String> {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let port = |input: &Entity<InputState>, what: &str| match text(input).as_str() {
            "" => Ok(0),
            t => t.parse::<u16>().map_err(|_| format!("{what}必須為 1–65535")),
        };
        // 以原本的資料為底，保留表單沒有的欄位。
        let mut host = self.original.clone().unwrap_or_default();
        host.name = text(&self.name);
        host.kind = self.kind.clone();
        host.folder = text(&self.folder);
        host.color = self.color;
        if self.kind == HostKind::Local {
            host.shell = Some(text(&self.shell)).filter(|s| !s.is_empty());
            return Ok(host);
        }
        host.host = text(&self.host);
        host.port = port(&self.port, "埠")?;
        host.credential = self.credential.clone();
        host.jump = self.jump.clone();
        host.forwards = self
            .forwards
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let n = i + 1;
                Ok(Forward {
                    kind: row.kind,
                    bind: text(&row.bind),
                    port: port(&row.port, &format!("第 {n} 筆埠轉發：監聽埠"))?,
                    target: text(&row.target),
                    target_port: port(&row.target_port, &format!("第 {n} 筆埠轉發：目標埠"))?,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(host)
    }

    fn render_ssh(&self, cx: &mut Context<Self>) -> Div {
        let data = &self.shared.read(cx).store.data;
        let credentials: Vec<String> = data.credentials.iter().map(|c| c.name.clone()).collect();
        let own = self.original.as_ref().map(|h| h.name.as_str());
        let jumps: Vec<String> = data
            .hosts
            .iter()
            .filter(|h| h.kind == HostKind::Ssh && Some(h.name.as_str()) != own)
            .map(|h| h.name.clone())
            .collect();

        let credential_label = match &self.credential {
            Some(c) => c.clone(),
            None if credentials.is_empty() => "尚無認證，請先新增".into(),
            None => "請選擇".into(),
        };
        let selected = credentials.iter().position(|c| Some(c) == self.credential.as_ref());
        let options = credentials.iter().map(SharedString::from).collect();
        let pick = picker(cx, move |form: &mut Self, i, _, _| {
            form.credential = credentials.get(i).cloned();
        });
        let credential = h_flex()
            .gap_2()
            .child(div().flex_1().child(dropdown(
                "credential",
                credential_label,
                options,
                selected,
                pick,
            )))
            .child(Button::new("new-credential").icon(Icon::new(IconName::Plus)).label("新增").on_click(
                cx.listener(|form, _, window, cx| {
                    let (shared, workspace) = (form.shared.clone(), form.workspace.clone());
                    let target = cx.weak_entity();
                    CredentialForm::open(None, &shared, workspace, Some(target), window, cx);
                }),
            ));

        let jump_label = self.jump.clone().unwrap_or_else(|| "不使用".into());
        let selected = jumps
            .iter()
            .position(|j| Some(j) == self.jump.as_ref())
            .map_or(0, |i| i + 1);
        let options =
            std::iter::once("不使用".into()).chain(jumps.iter().map(SharedString::from)).collect();
        let pick = picker(cx, move |form: &mut Self, i, _, _| {
            form.jump = i.checked_sub(1).and_then(|i| jumps.get(i).cloned());
        });

        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(field("主機", Input::new(&self.host)).flex_1())
                    .child(field("埠", Input::new(&self.port)).w(rems(6.0))),
            )
            .child(field("認證", credential))
            .child(field("跳板", dropdown("jump", jump_label, options, Some(selected), pick)))
            .child(self.render_forwards(cx))
    }

    fn render_forwards(&self, cx: &mut Context<Self>) -> Div {
        let rows = self.forwards.iter().enumerate().map(|(i, row)| {
            let is_local = row.kind == ForwardKind::Local;
            let label = if is_local { "-L 本機" } else { "-R 遠端" };
            let pick = picker(cx, move |form: &mut Self, picked, _, _| {
                form.forwards[i].kind =
                    if picked == 0 { ForwardKind::Local } else { ForwardKind::Remote };
            });
            let bind = Forward { bind: row.bind.read(cx).value().into(), ..Default::default() };
            let public = is_local && bind.is_public();
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(div().w(rems(6.0)).child(dropdown(
                            ("forward-kind", i),
                            label,
                            vec!["-L 本機".into(), "-R 遠端".into()],
                            Some(!is_local as usize),
                            pick,
                        )))
                        .child(div().flex_1().child(Input::new(&row.bind)))
                        .child(div().w(rems(4.25)).child(Input::new(&row.port)))
                        .child(Icon::new(IconName::ArrowRight).small())
                        .child(div().flex_1().child(Input::new(&row.target)))
                        .child(div().w(rems(4.25)).child(Input::new(&row.target_port)))
                        .child(
                            Button::new(("forward-remove", i))
                                .ghost()
                                .icon(Icon::new(IconName::X))
                                .tooltip("移除這筆轉發")
                                .accessibility_label("移除這筆轉發")
                                .on_click(cx.listener(move |form, _, _, cx| {
                                    form.forwards.remove(i);
                                    cx.notify();
                                })),
                        ),
                )
                .when(public, |s| {
                    s.child(warning("這是公開位址，其他電腦可以經由這個埠連入。", cx))
                })
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_sm().font_medium().child("埠轉發"))
                    .child(
                        Button::new("forward-add")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Plus))
                            .label("新增轉發")
                            .on_click(cx.listener(|form, _, window, cx| {
                                let row = ForwardRow::new(&Forward::default(), window, cx);
                                form.forwards.push(row);
                                cx.notify();
                            })),
                    ),
            )
            .children(rows)
            .when(!self.forwards.is_empty(), |s| {
                s.child(hint("監聽位址留空時只綁定 127.0.0.1。順序為監聽位址、埠 → 目標主機、埠。", cx))
            })
    }

    fn render_colors(&self, cx: &mut Context<Self>) -> Div {
        let choices = std::iter::once(None).chain(LabelColor::ALL.into_iter().map(Some));
        h_flex().gap_1p5().children(choices.enumerate().map(|(i, color)| {
            let selected = self.color == color;
            let label = color.map_or("無", LabelColor::label);
            div()
                .id(("color", i))
                .size(rems(1.75))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(if selected { cx.theme().foreground } else { transparent_black() })
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(|s| s.border_color(cx.theme().ring))
                .role(Role::RadioButton)
                .aria_label(SharedString::from(format!("標籤顏色：{label}")))
                .tooltip(move |window, cx| {
                    component::tooltip::Tooltip::new(label).build(window, cx)
                })
                .child(match color {
                    None => Icon::new(IconName::Ban).small().into_any_element(),
                    Some(c) => {
                        div().size(rems(1.125)).rounded_full().bg(rgb(c.rgb())).into_any_element()
                    },
                })
                .on_click(cx.listener(move |form, _, _, cx| {
                    form.color = color;
                    cx.notify();
                }))
        }))
    }
}

impl ForwardRow {
    fn new(f: &Forward, window: &mut Window, cx: &mut App) -> Self {
        let port = |p: u16| if p == 0 { String::new() } else { p.to_string() };
        Self {
            kind: f.kind,
            bind: text_input(&f.bind, "127.0.0.1", window, cx),
            port: text_input(&port(f.port), "埠", window, cx),
            target: text_input(&f.target, "目標主機", window, cx),
            target_port: text_input(&port(f.target_port), "埠", window, cx),
        }
    }
}

impl Form for HostForm {
    fn ok_text(&self) -> Option<&'static str> {
        Some("儲存")
    }

    fn first_input(&self) -> Option<Entity<InputState>> {
        Some(self.name.clone())
    }

    fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let original = self.original.as_ref().map(|h| h.name.clone());
        let saved = self.build(cx).and_then(|host| {
            let name = host.name.trim().to_owned();
            self.shared
                .update(cx, |s, cx| {
                    cx.notify();
                    s.store.save_host(original.as_deref(), host)
                })
                .map_err(|e| format!("{e:#}"))?;
            Ok(name)
        });
        match saved {
            Ok(name) => {
                if let Some(original) = original {
                    let _ = self.workspace.update(cx, |w, cx| w.host_renamed(&original, &name, cx));
                }
                true
            },
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                false
            },
        }
    }
}

impl Render for HostForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_local = self.kind == HostKind::Local;
        let folders = self.shared.read(cx).store.folders();
        let options = folders.iter().map(SharedString::from).collect();
        let pick = picker(cx, move |form: &mut Self, i, window, cx| {
            let folder = folders[i].clone();
            form.folder.update(cx, |input, cx| input.set_value(folder, window, cx));
        });
        let kinds = [(HostKind::Ssh, "SSH", IconName::Server), (HostKind::Local, "本機", IconName::SquareTerminal)];
        let kinds = h_flex().gap_2().children(kinds.into_iter().map(|(kind, label, icon)| {
            let selected = self.kind == kind;
            Button::new(label)
                .outline()
                .icon(Icon::new(icon))
                .label(label)
                .toggled(selected)
                .when(selected, |b| b.border_color(cx.theme().primary).text_color(cx.theme().link))
                .on_click(cx.listener(move |form, _, _, cx| {
                    form.kind = kind.clone();
                    cx.notify();
                }))
        }));
        v_flex()
            .gap_4()
            .child(field("名稱", Input::new(&self.name)))
            .child(field("類型", kinds))
            .map(|form| {
                if is_local {
                    form.child(
                        field("Shell", Input::new(&self.shell))
                            .child(hint("程式名稱或完整路徑，不能帶參數。", cx)),
                    )
                } else {
                    form.child(self.render_ssh(cx))
                }
            })
            .child(field(
                "資料夾",
                h_flex().gap_2().child(div().flex_1().child(Input::new(&self.folder))).when(
                    !self.shared.read(cx).store.folders().is_empty(),
                    |row| {
                        row.child(div().w(rems(6.5)).child(dropdown(
                            "folder",
                            "現有",
                            options,
                            None,
                            pick,
                        )))
                    },
                ),
            ))
            .child(field("標籤顏色", self.render_colors(cx)))
            .children(error_line(&self.error, cx))
    }
}

// ---- 認證 ----

pub struct CredentialList {
    shared: Entity<Shared>,
    workspace: WeakEntity<Workspace>,
}

impl CredentialList {
    pub fn open(
        shared: &Entity<Shared>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let shared = shared.clone();
        let form = cx.new(|cx| {
            cx.observe(&shared, |_, _, cx| cx.notify()).detach();
            Self { shared, workspace }
        });
        show("認證", 480.0, form, window, cx);
    }
}

impl Form for CredentialList {
    fn ok_text(&self) -> Option<&'static str> {
        None
    }
    fn first_input(&self) -> Option<Entity<InputState>> {
        None
    }
    fn submit(&mut self, _: &mut Window, _: &mut Context<Self>) -> bool {
        true
    }
}

impl Render for CredentialList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.read(cx);
        let locked = shared.store.vault_state() == VaultState::Locked;
        let unsaved = shared.store.needs_master_password();
        let list: Vec<_> = shared
            .store
            .data
            .credentials
            .iter()
            .map(|c| (c.name.clone(), c.user.clone(), shared.store.credential_usage(&c.name)))
            .collect();
        let is_empty = list.is_empty();
        let rows = list.into_iter().enumerate().map(|(i, (name, user, usage))| {
            let (edit, delete) = (name.clone(), name.clone());
            h_flex()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(Icon::new(IconName::KeyRound).small().text_color(cx.theme().muted_foreground))
                .child(
                    v_flex().flex_1().min_w_0().child(div().truncate().text_sm().child(name)).child(
                        hint(format!("{user} · {usage} 台主機使用"), cx).truncate(),
                    ),
                )
                .child(
                    Button::new(("edit", i))
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Pencil))
                        .tooltip("編輯")
                        .accessibility_label("編輯")
                        .disabled(locked)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let (shared, workspace) = (this.shared.clone(), this.workspace.clone());
                            CredentialForm::open(Some(&edit), &shared, workspace, None, window, cx);
                        })),
                )
                .child(
                    Button::new(("delete", i))
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Trash))
                        .tooltip("刪除")
                        .accessibility_label("刪除")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let message = match usage {
                                0 => "目前沒有主機使用這組認證。刪除後無法復原。".to_owned(),
                                n => format!(
                                    "有 {n} 台主機正在使用這組認證，刪除後需要為它們另選認證才能連線。"
                                ),
                            };
                            let (shared, name) = (this.shared.clone(), delete.clone());
                            confirm(
                                format!("刪除認證「{name}」？"),
                                message,
                                "刪除",
                                true,
                                move |window, cx| {
                                    let result = shared.update(cx, |s, cx| {
                                        cx.notify();
                                        s.store.delete_credential(&name)
                                    });
                                    if let Err(e) = result {
                                        notify_error(format!("{e:#}"), window, cx);
                                    }
                                },
                                window,
                                cx,
                            );
                        })),
                )
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .gap_3()
            .when(is_empty, |s| {
                s.child(hint("認證是一組可重複使用的帳號密碼，多台主機可以共用同一組。", cx))
            })
            .child(v_flex().children(rows))
            .when(unsaved, |s| {
                s.child(warning("尚未設定主密碼，密碼只留在記憶體中，關閉程式後會消失。", cx))
            })
            .child(if locked {
                h_flex()
                    .justify_between()
                    .child(hint("已鎖定，解鎖後才能新增或編輯。", cx))
                    .child(
                        Button::new("unlock")
                            .icon(Icon::new(IconName::Lock))
                            .label("輸入主密碼")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let (shared, workspace) =
                                    (this.shared.clone(), this.workspace.clone());
                                MasterForm::open(Master::Unlock, None, &shared, workspace, window, cx);
                            })),
                    )
            } else {
                h_flex().child(
                    Button::new("add")
                        .icon(Icon::new(IconName::Plus))
                        .label("新增認證")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let (shared, workspace) = (this.shared.clone(), this.workspace.clone());
                            CredentialForm::open(None, &shared, workspace, None, window, cx);
                        })),
                )
            })
    }
}

pub struct CredentialForm {
    shared: Entity<Shared>,
    workspace: WeakEntity<Workspace>,
    original: Option<String>,
    /// 由主機表單開啟時，儲存後自動選取。
    target: Option<WeakEntity<HostForm>>,
    name: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    error: Option<String>,
}

impl CredentialForm {
    pub fn open(
        original: Option<&str>,
        shared: &Entity<Shared>,
        workspace: WeakEntity<Workspace>,
        target: Option<WeakEntity<HostForm>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if shared.read(cx).store.vault_state() == VaultState::Locked {
            MasterForm::open(Master::Unlock, None, shared, workspace, window, cx);
            return;
        }
        let user = original
            .and_then(|o| shared.read(cx).store.data.credential(o))
            .map(|c| c.user.clone())
            .unwrap_or_default();
        let password_hint = if original.is_some() { "留空表示沿用原密碼" } else { "" };
        let form = cx.new(|cx| Self {
            name: text_input(original.unwrap_or_default(), "例如：公司伺服器", window, cx),
            user: text_input(&user, "登入帳號", window, cx),
            password: password_input(password_hint, window, cx),
            shared: shared.clone(),
            workspace,
            original: original.map(str::to_owned),
            target,
            error: None,
        });
        let title = if original.is_some() { "編輯認證" } else { "新增認證" };
        show(title, 420.0, form, window, cx);
    }
}

impl Form for CredentialForm {
    fn ok_text(&self) -> Option<&'static str> {
        Some("儲存")
    }

    fn first_input(&self) -> Option<Entity<InputState>> {
        Some(self.name.clone())
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.name.read(cx).value();
        let user = self.user.read(cx).value();
        let password = self.password.read(cx).value();
        let original = self.original.clone();
        let saved = self.shared.update(cx, |s, cx| {
            cx.notify();
            s.store.save_credential(original.as_deref(), &name, &user, &password)
        });
        if let Err(e) = saved {
            self.error = Some(format!("{e:#}"));
            cx.notify();
            return false;
        }
        if let Some(target) = &self.target {
            let _ = target.update(cx, |form, cx| {
                form.credential = Some(name.trim().to_owned());
                cx.notify();
            });
        }
        if self.shared.read(cx).store.needs_master_password() {
            let (shared, workspace) = (self.shared.clone(), self.workspace.clone());
            window.defer(cx, move |window, cx| {
                MasterForm::open(Master::Set, None, &shared, workspace, window, cx);
            });
        }
        true
    }
}

impl Render for CredentialForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_4()
            .child(field("名稱", Input::new(&self.name)))
            .child(field("使用者", Input::new(&self.user)))
            .child(field("密碼", Input::new(&self.password).mask_toggle()))
            .children(error_line(&self.error, cx))
    }
}

// ---- 主密碼 ----

#[derive(Clone, Copy, PartialEq)]
pub enum Master {
    Set,
    Unlock,
    Change,
}

pub struct MasterForm {
    mode: Master,
    /// 解鎖後接著連線的主機。
    then: Option<String>,
    shared: Entity<Shared>,
    workspace: WeakEntity<Workspace>,
    current: Entity<InputState>,
    new: Entity<InputState>,
    again: Entity<InputState>,
    error: Option<String>,
}

impl MasterForm {
    pub fn open(
        mode: Master,
        then: Option<String>,
        shared: &Entity<Shared>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let form = cx.new(|cx| Self {
            mode,
            then,
            shared: shared.clone(),
            workspace,
            current: password_input("", window, cx),
            new: password_input("", window, cx),
            again: password_input("", window, cx),
            error: None,
        });
        let title = match mode {
            Master::Set => "設定主密碼",
            Master::Unlock => "輸入主密碼",
            Master::Change => "變更主密碼",
        };
        show(title, 420.0, form, window, cx);
    }
}

impl Form for MasterForm {
    fn ok_text(&self) -> Option<&'static str> {
        Some(match self.mode {
            Master::Set => "設定",
            Master::Unlock => "解鎖",
            Master::Change => "變更",
        })
    }

    fn first_input(&self) -> Option<Entity<InputState>> {
        Some(if self.mode == Master::Set { &self.new } else { &self.current }.clone())
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let value = |input: &Entity<InputState>| zeroize::Zeroizing::new(input.read(cx).value().to_string());
        let (current, new, again) = (value(&self.current), value(&self.new), value(&self.again));
        let mode = self.mode;
        let result = self.shared.update(cx, |s, cx| {
            cx.notify();
            match mode {
                Master::Set => s.store.set_master(&new, &again),
                Master::Change => s.store.change_master(&current, &new, &again),
                Master::Unlock => match s.store.unlock(&current) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(anyhow::anyhow!("主密碼不正確，請再試一次")),
                    Err(e) => Err(e),
                },
            }
        });
        if let Err(e) = result {
            self.error = Some(format!("{e:#}"));
            cx.notify();
            return false;
        }
        if mode == Master::Change {
            window.push_notification(Notification::success("主密碼已變更"), cx);
        }
        if let Some(host) = self.then.take() {
            let workspace = self.workspace.clone();
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |w, cx| w.open_host(&host, window, cx));
            });
        }
        true
    }
}

impl Render for MasterForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = match self.mode {
            Master::Set => "主密碼用來加密所有保存的密碼。程式不會保存主密碼，忘記就無法還原已保存的密碼。",
            Master::Unlock => "解鎖後才能使用保存的密碼連線。取消後仍可使用本機終端機。",
            Master::Change => "所有保存的密碼會改用新的主密碼重新加密。",
        };
        v_flex()
            .gap_4()
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(text))
            .when(self.mode != Master::Set, |s| {
                let label = if self.mode == Master::Change { "目前的主密碼" } else { "主密碼" };
                s.child(field(label, Input::new(&self.current).mask_toggle()))
            })
            .when(self.mode != Master::Unlock, |s| {
                s.child(field("新的主密碼", Input::new(&self.new).mask_toggle()))
                    .child(field("再輸入一次", Input::new(&self.again).mask_toggle()))
            })
            .children(error_line(&self.error, cx))
    }
}

// ---- 資料夾 ----

pub struct FolderForm {
    shared: Entity<Shared>,
    parent: String,
    name: Entity<InputState>,
    error: Option<String>,
}

impl FolderForm {
    pub fn open(parent: &str, shared: &Entity<Shared>, window: &mut Window, cx: &mut App) {
        let form = cx.new(|cx| Self {
            shared: shared.clone(),
            parent: parent.to_owned(),
            name: text_input("", "例如：測試機", window, cx),
            error: None,
        });
        let title = if parent.is_empty() { "新增資料夾" } else { "新增子資料夾" };
        show(title, 400.0, form, window, cx);
    }
}

impl Form for FolderForm {
    fn ok_text(&self) -> Option<&'static str> {
        Some("新增")
    }

    fn first_input(&self) -> Option<Entity<InputState>> {
        Some(self.name.clone())
    }

    fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = normalize_folder(&self.name.read(cx).value());
        let path = match (self.parent.as_str(), name.as_str()) {
            ("", _) | (_, "") => name,
            (parent, name) => format!("{parent}/{name}"),
        };
        let result = self.shared.update(cx, |s, cx| {
            cx.notify();
            s.store.create_folder(&path)
        });
        self.error = result.err().map(|e| format!("{e:#}"));
        cx.notify();
        self.error.is_none()
    }
}

impl Render for FolderForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_4()
            .when(!self.parent.is_empty(), |s| s.child(hint(format!("建立在「{}」中", self.parent), cx)))
            .child(field("名稱", Input::new(&self.name)))
            .children(error_line(&self.error, cx))
    }
}

// ---- 設定 ----

pub struct SettingsForm {
    shared: Entity<Shared>,
    workspace: WeakEntity<Workspace>,
    original: Settings,
    font_size: Entity<SliderState>,
    ui_scale: Entity<SliderState>,
    /// 拖曳中的縮放值，放開後才套用。
    scale_preview: f32,
    fonts: Entity<InputState>,
    scrollback: Entity<InputState>,
    error: Option<String>,
}

impl SettingsForm {
    pub fn open(
        shared: &Entity<Shared>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let original = shared.read(cx).settings.clone();
        let shared = shared.clone();
        let form = cx.new(|cx| {
            cx.observe(&shared, |_, _, cx| cx.notify()).detach();
            let slider = |(min, max): (f32, f32), step: f32, value: f32, cx: &mut Context<Self>| {
                cx.new(|_| SliderState::new().min(min).max(max).step(step).default_value(value))
            };
            let font_size = slider(FONT_SIZE, 1.0, original.font_size, cx);
            let ui_scale = slider(UI_SCALE, 5.0, original.ui_scale, cx);
            cx.subscribe(&font_size, |form: &mut Self, _, event, cx| {
                let (SliderEvent::Change(v) | SliderEvent::Release(v)) = event;
                let size = v.start();
                form.change(cx, |s| s.font_size = size);
            })
            .detach();
            cx.subscribe(&ui_scale, |form: &mut Self, _, event, cx| match event {
                SliderEvent::Change(v) => {
                    form.scale_preview = v.start();
                    cx.notify();
                },
                SliderEvent::Release(v) => {
                    let scale = v.start();
                    form.scale_preview = scale;
                    form.change(cx, |s| s.ui_scale = scale);
                },
            })
            .detach();
            let fonts = text_input(&original.fonts.join(", "), "Consolas", window, cx);
            cx.subscribe(&fonts, |form: &mut Self, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let fonts = parse_fonts(&input.read(cx).value());
                    form.change(cx, |s| s.fonts = fonts);
                }
            })
            .detach();
            Self {
                scale_preview: original.ui_scale,
                scrollback: text_input(&original.scrollback.to_string(), "3000", window, cx),
                font_size,
                ui_scale,
                fonts,
                original,
                shared,
                workspace,
                error: None,
            }
        });
        show("設定", 560.0, form, window, cx);
    }

    /// 立即預覽，按「儲存」才寫入檔案。
    fn change(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        self.shared.update(cx, |s, cx| {
            f(&mut s.settings);
            s.settings = std::mem::take(&mut s.settings).clamped();
            cx.notify();
        });
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = Settings::default();
        let set = |state: &Entity<SliderState>, value: f32, window: &mut Window, cx: &mut Context<Self>| {
            state.update(cx, |s, cx| s.set_value(value, window, cx));
        };
        set(&self.font_size, defaults.font_size, window, cx);
        set(&self.ui_scale, defaults.ui_scale, window, cx);
        self.scale_preview = defaults.ui_scale;
        let (fonts, lines) = (defaults.fonts.join(", "), defaults.scrollback.to_string());
        self.fonts.update(cx, |i, cx| i.set_value(fonts, window, cx));
        self.scrollback.update(cx, |i, cx| i.set_value(lines, window, cx));
        self.change(cx, |s| {
            // 歷史行數等到儲存才生效；側欄收合不屬於這個視窗。
            *s = Settings {
                scrollback: s.scrollback,
                sidebar_collapsed: s.sidebar_collapsed,
                ..defaults
            };
        });
    }
}

fn parse_fonts(text: &str) -> Vec<String> {
    text.split([',', '，', '、']).map(|f| f.trim().to_owned()).filter(|f| !f.is_empty()).collect()
}

impl Form for SettingsForm {
    fn ok_text(&self) -> Option<&'static str> {
        Some("儲存")
    }

    fn first_input(&self) -> Option<Entity<InputState>> {
        None
    }

    fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let lines = self.scrollback.read(cx).value().replace([',', ' '], "").parse::<usize>();
        let Some(lines) = lines.ok().filter(|n| *n <= MAX_SCROLLBACK) else {
            self.error = Some("回捲緩衝行數必須是 0 到 100,000 的整數".into());
            cx.notify();
            return false;
        };
        self.change(cx, |s| s.scrollback = lines);
        if let Err(e) = self.shared.read(cx).save_settings() {
            self.error = Some(format!("無法儲存設定：{e:#}"));
            cx.notify();
            return false;
        }
        true
    }

    fn cancel(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let original = self.original.clone();
        self.change(cx, |s| *s = original);
    }
}

impl Render for SettingsForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.read(cx);
        let s = shared.settings.clone();
        let vault = shared.store.vault_state();
        let missing: Vec<_> = s.fonts.iter().filter(|f| !shared.is_installed(f)).cloned().collect();
        let font_note = match missing.len() {
            0 => "使用第一個已安裝的字型，其餘用來補缺字。以逗號分隔。".to_owned(),
            _ => format!("未安裝：{}。會改用下一個可用的字型。", missing.join("、")),
        };

        // 標籤在左、控制項在右。
        let row = |label: &'static str, note: Option<String>, control: AnyElement, cx: &App| {
            h_flex()
                .gap_4()
                .min_h(rems(2.0))
                .child(
                    v_flex()
                        .flex_1()
                        .child(div().text_sm().child(label))
                        .children(note.map(|n| hint(n, cx))),
                )
                .child(div().w(rems(15.0)).flex_none().flex().justify_end().child(control))
        };
        let toggle = |id: &'static str,
                      on: bool,
                      set: fn(&mut Settings, bool),
                      cx: &mut Context<Self>| {
            Switch::new(id)
                .checked(on)
                .accessibility_label(id)
                .on_change(cx.listener(move |form, on: &bool, _, cx| {
                    let on = *on;
                    form.change(cx, |s| set(s, on));
                }))
                .into_any_element()
        };
        let slider = |state: &Entity<SliderState>, label: String| {
            h_flex()
                .w_full()
                .gap_3()
                .child(Slider::new(state).flex_1())
                .child(div().w(rems(3.0)).text_sm().text_right().child(label))
                .into_any_element()
        };
        let section = |title: &'static str| div().pt_3().font_semibold().child(title);

        let themes = ThemeName::ALL.iter().map(|t| t.label().into()).collect();
        let theme = dropdown(
            "theme",
            s.theme.label(),
            themes,
            ThemeName::ALL.iter().position(|t| *t == s.theme),
            picker(cx, |form: &mut Self, i, _, cx| form.change(cx, |s| s.theme = ThemeName::ALL[i])),
        );
        let actions = UrlAction::ALL.iter().map(|a| a.label().into()).collect();
        let url = dropdown(
            "url",
            s.url_action.label(),
            actions,
            UrlAction::ALL.iter().position(|a| *a == s.url_action),
            picker(cx, |form: &mut Self, i, _, cx| {
                form.change(cx, |s| s.url_action = UrlAction::ALL[i])
            }),
        );
        let (master_note, master_label, mode) = match vault {
            VaultState::Unset => ("尚未設定", "設定主密碼", Master::Set),
            VaultState::Locked => ("已鎖定", "解鎖", Master::Unlock),
            VaultState::Unlocked => ("已解鎖", "變更主密碼", Master::Change),
        };
        let master = Button::new("master")
            .label(master_label)
            .on_click(cx.listener(move |form, _, window, cx| {
                let (shared, workspace) = (form.shared.clone(), form.workspace.clone());
                MasterForm::open(mode, None, &shared, workspace, window, cx);
            }))
            .into_any_element();
        let copy = toggle("選取時自動複製", s.copy_on_select, |s, v| s.copy_on_select = v, cx);
        let integration =
            toggle("SSH shell integration", s.shell_integration, |s, v| s.shell_integration = v, cx);
        let colors = toggle("SSH 輸入列上色", s.command_colors, |s, v| s.command_colors = v, cx);
        let failures = toggle("標記失敗的指令", s.mark_failures, |s, v| s.mark_failures = v, cx);
        let reconnect =
            toggle("SSH 斷線自動重連", s.auto_reconnect, |s, v| s.auto_reconnect = v, cx);

        v_flex()
            .gap_2()
            .child(section("外觀").pt_0())
            .child(row("主題", None, theme.into_any_element(), cx))
            .child(row(
                "介面縮放",
                None,
                slider(&self.ui_scale, format!("{:.0}%", self.scale_preview)),
                cx,
            ))
            .child(row(
                "終端機字體大小",
                None,
                slider(&self.font_size, format!("{:.0} px", s.font_size)),
                cx,
            ))
            .child(row("終端機字型", Some(font_note), Input::new(&self.fonts).into_any_element(), cx))
            .child(section("終端機"))
            .child(row("選取時自動複製", None, copy, cx))
            .child(row("點擊網址時", None, url.into_any_element(), cx))
            .child(row(
                "回捲緩衝行數",
                Some("每個分頁分別計算，儲存後生效。".into()),
                Input::new(&self.scrollback).into_any_element(),
                cx,
            ))
            .child(section("SSH"))
            .child(row("Shell integration", Some("新連線才生效。".into()), integration, cx))
            .child(row("輸入列上色", None, colors, cx))
            .child(row("標記失敗的指令", Some("需要 shell integration。".into()), failures, cx))
            .child(row("斷線自動重連", None, reconnect, cx))
            .child(section("安全"))
            .child(row("主密碼", Some(master_note.into()), master, cx))
            .child(
                h_flex().pt_2().child(
                    Button::new("reset")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::RotateCcw))
                        .label("全部重設為預設值")
                        .on_click(cx.listener(|form, _, window, cx| form.reset(window, cx))),
                ),
            )
            .children(error_line(&self.error, cx))
    }
}
