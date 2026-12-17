//! First-run Setup Wizard.
//!
//! Opens on first launch (and from Settings / the command palette / the landing banner) to
//! create the user's default author (signature block, `FROM:` office symbol, contact info) and
//! their default letterhead. Nothing personal is pre-filled before this runs.
//!
//! Two paths:
//! - **USAFA Cadet** preset: name, class year (-> cadet grade), and squadron (-> `CS-NN`
//!   office symbol + squadron patch as the upper-right unit seal). Everything else (USAF,
//!   Academy letterhead, city line) is known.
//! - **Everyone else**: name, rank, service, duty title, office symbol, contact info, then the
//!   organization letterhead line and date format.
//!
//! "Set up later" closes the wizard without saving anything.

use chrono::Utc;
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, SharedString,
    Subscription, Window, div, img, prelude::*, px,
};
use mfr_core::{
    Branch, CADET_SQUADRONS, CadetProfile, CadetSquadron, DateFormat, DocumentKind, LetterheadMode,
    PersonRecord, Rank, SignatureBlock, USAFA_ORGANIZATION_LINE, current_cadet_classes,
};
use mfr_store::{AppSettings, SetupStatus};
use uuid::Uuid;

use crate::modals::settings::{
    choice_pill, field_label, input_box, primary_button, secondary_button, section_card,
};
use crate::text_input::{InputColors, TextInput, TextInputEvent};
use crate::theme::Theme;

/// Branches offered on the general path.
const BRANCHES: [Branch; 9] = [
    Branch::USAF,
    Branch::USSF,
    Branch::USAFR,
    Branch::ANG,
    Branch::DAF,
    Branch::USA,
    Branch::USN,
    Branch::USMC,
    Branch::USCG,
];

/// Events emitted to [`crate::workspace::WorkspaceView`].
#[derive(Debug, Clone)]
pub enum SetupWizardEvent {
    /// Save `person` as the default author and persist `settings` (status `Completed`).
    Finished {
        person: Box<PersonRecord>,
        settings: AppSettings,
    },
    /// "Set up later": close without saving a profile.
    Later,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupPath {
    Cadet,
    General,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Welcome,
    CadetDetails,
    GeneralIdentity,
    GeneralLetterhead,
    Review,
}

pub struct SetupWizard {
    theme: Theme,
    base_settings: AppSettings,
    step: Step,
    path: SetupPath,
    // Shared identity fields.
    first_name: Entity<TextInput>,
    middle_initial: Entity<TextInput>,
    last_name: Entity<TextInput>,
    email: Entity<TextInput>,
    phone: Entity<TextInput>,
    // Cadet path.
    class_year: Option<i32>,
    squadron: Option<u8>,
    squadron_query: Entity<TextInput>,
    // General path.
    rank: Entity<TextInput>,
    duty_title: Entity<TextInput>,
    org_symbol: Entity<TextInput>,
    org_name: Entity<TextInput>,
    letterhead_org: Entity<TextInput>,
    branch: Branch,
    date_format: DateFormat,
    error: Option<String>,
    /// Default author being re-configured (re-running setup updates it instead of adding a
    /// duplicate person, and fields the wizard doesn't ask about are carried forward).
    existing: Option<PersonRecord>,
    focus_handle: FocusHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SetupWizardEvent> for SetupWizard {}

impl Focusable for SetupWizard {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SetupWizard {
    /// `existing` is the current default author, if any: its details pre-fill the form and
    /// finishing updates that record.
    pub fn new(
        theme: Theme,
        settings: AppSettings,
        existing: Option<&PersonRecord>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mk_with = |initial: String, placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| TextInput::new(initial, cx).placeholder(placeholder))
        };
        let mk = |placeholder: &'static str, cx: &mut Context<Self>| mk_with(String::new(), placeholder, cx);
        let field = |f: fn(&PersonRecord) -> Option<String>| existing.and_then(f).unwrap_or_default();
        let first_name = mk_with(field(|p| Some(p.first_name.clone())), "First name", cx);
        let middle_initial = mk_with(field(|p| p.middle_initial.clone()), "MI", cx);
        let last_name = mk_with(field(|p| Some(p.last_name.clone())), "Last name", cx);
        let email = mk_with(field(|p| p.email.clone()), "Email (optional)", cx);
        let phone = mk_with(
            field(|p| p.dsn_phone.clone().or_else(|| p.comm_phone.clone())),
            "Phone (optional)",
            cx,
        );
        let squadron_query = mk("Type your squadron: 5, CS-05, or Wolfpack", cx);
        // General-path fields only pre-fill from a non-cadet profile.
        let general = existing.filter(|p| !p.rank.is_cadet());
        let gfield = |f: fn(&PersonRecord) -> Option<String>| general.and_then(f).unwrap_or_default();
        let rank = mk_with(
            gfield(|p| (p.rank != Rank::Civilian || p.custom_rank.is_some()).then(|| p.rank_abbreviation())),
            "Rank (e.g., Capt, TSgt, GS-12) — blank for civilians",
            cx,
        );
        let duty_title = mk_with(gfield(|p| Some(p.duty_title.clone())), "Duty title (e.g., Director of Operations)", cx);
        let org_symbol = mk_with(gfield(|p| Some(p.org_symbol.clone())), "Office symbol (e.g., 20 FW/CC)", cx);
        let org_name = mk_with(
            gfield(|p| p.org_name.clone()),
            "Organization name for the signature block (optional)",
            cx,
        );
        let letterhead_prefill = if settings.setup_status == SetupStatus::Completed
            && settings.organization_line != USAFA_ORGANIZATION_LINE
        {
            settings.organization_line.clone()
        } else {
            String::new()
        };
        let letterhead_org = mk_with(
            letterhead_prefill,
            "Letterhead line 2 (e.g., 20TH FIGHTER WING (ACC))",
            cx,
        );
        let cadet = existing.filter(|p| p.rank.is_cadet());
        let squadron = cadet.and_then(|p| CadetSquadron::find(&p.org_symbol)).map(|s| s.number);
        let class_year = cadet.and_then(|p| {
            current_cadet_classes(Utc::now().date_naive())
                .into_iter()
                .find(|(_, r)| *r == p.rank)
                .map(|(y, _)| y)
        });

        let sub = cx.subscribe_in(&squadron_query, window, |this, input, ev: &TextInputEvent, _, cx| {
            if matches!(ev, TextInputEvent::Changed) {
                let query = input.read(cx).text().to_string();
                if let Some(sq) = CadetSquadron::find(&query) {
                    this.squadron = Some(sq.number);
                    this.error = None;
                } else if !query.trim().is_empty() {
                    this.squadron = None;
                }
                cx.notify();
            }
        });

        let wizard = Self {
            theme,
            date_format: settings.date_format,
            base_settings: settings,
            step: Step::Welcome,
            path: SetupPath::Cadet,
            first_name,
            middle_initial,
            last_name,
            email,
            phone,
            class_year,
            squadron,
            squadron_query,
            rank,
            duty_title,
            org_symbol,
            org_name,
            letterhead_org,
            branch: general.map_or(Branch::USAF, |p| p.branch),
            error: None,
            existing: existing.cloned(),
            focus_handle: cx.focus_handle(),
            _subs: vec![sub],
        };
        wizard.sync_colors(cx);
        wizard
    }

    fn inputs(&self) -> [&Entity<TextInput>; 11] {
        [
            &self.first_name,
            &self.middle_initial,
            &self.last_name,
            &self.email,
            &self.phone,
            &self.squadron_query,
            &self.rank,
            &self.duty_title,
            &self.org_symbol,
            &self.org_name,
            &self.letterhead_org,
        ]
    }

    fn sync_colors(&self, cx: &mut Context<Self>) {
        let colors = InputColors {
            placeholder: self.theme.text_muted.opacity(0.65),
            cursor: self.theme.accent,
            selection: self.theme.accent.opacity(0.28),
        };
        for input in self.inputs() {
            input.update(cx, |i, cx| i.set_colors(colors, cx));
        }
    }

    fn text(&self, input: &Entity<TextInput>, cx: &gpui::App) -> String {
        input.read(cx).text().trim().to_string()
    }

    fn opt_text(&self, input: &Entity<TextInput>, cx: &gpui::App) -> Option<String> {
        Some(self.text(input, cx)).filter(|s| !s.is_empty())
    }

    fn steps(&self) -> &'static [Step] {
        match self.path {
            SetupPath::Cadet => &[Step::Welcome, Step::CadetDetails, Step::Review],
            SetupPath::General => &[
                Step::Welcome,
                Step::GeneralIdentity,
                Step::GeneralLetterhead,
                Step::Review,
            ],
        }
    }

    /// Parity fixtures: the current step, for state dumps.
    #[cfg(feature = "parity")]
    pub fn step_name(&self) -> String {
        format!("{:?}", self.step)
    }

    /// Screenshot harness: jumps to the Review step of a filled-in cadet preset.
    #[cfg(feature = "parity")]
    pub fn screenshot_cadet_review(&mut self, cx: &mut Context<Self>) {
        self.path = SetupPath::Cadet;
        self.class_year = current_cadet_classes(Utc::now().date_naive()).first().map(|(y, _)| *y);
        self.squadron = Some(21);
        self.go(Step::Review, cx);
    }

    fn go(&mut self, step: Step, cx: &mut Context<Self>) {
        self.step = step;
        self.error = None;
        cx.notify();
    }

    fn choose_path(&mut self, path: SetupPath, cx: &mut Context<Self>) {
        self.path = path;
        let next = self.steps()[1];
        self.go(next, cx);
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        let steps = self.steps();
        if let Some(i) = steps.iter().position(|s| *s == self.step)
            && i > 0
        {
            let prev = steps[i - 1];
            self.go(prev, cx);
        }
    }

    /// Validates the current step and advances (or finishes from the review step).
    fn next(&mut self, cx: &mut Context<Self>) {
        if self.step == Step::Review {
            self.finish(cx);
            return;
        }
        if let Err(msg) = self.validate_step(cx) {
            self.error = Some(msg);
            cx.notify();
            return;
        }
        let steps = self.steps();
        if let Some(i) = steps.iter().position(|s| *s == self.step)
            && let Some(next) = steps.get(i + 1)
        {
            let next = *next;
            self.go(next, cx);
        }
    }

    fn validate_step(&self, cx: &gpui::App) -> Result<(), String> {
        let need_name = || {
            if self.text(&self.first_name, cx).is_empty() || self.text(&self.last_name, cx).is_empty() {
                Err("Enter your first and last name.".to_string())
            } else {
                Ok(())
            }
        };
        match self.step {
            Step::CadetDetails => {
                need_name()?;
                if self.class_year.is_none() {
                    return Err("Pick your class year.".into());
                }
                if self.squadron.is_none() {
                    return Err("Pick your squadron.".into());
                }
                Ok(())
            }
            Step::GeneralIdentity => {
                need_name()?;
                if self.text(&self.org_symbol, cx).is_empty() {
                    return Err("Enter your office symbol (it goes on FROM: and MFR signature blocks).".into());
                }
                Ok(())
            }
            Step::GeneralLetterhead => {
                if self.text(&self.letterhead_org, cx).is_empty() {
                    return Err("Enter your organization's letterhead line.".into());
                }
                Ok(())
            }
            Step::Welcome | Step::Review => Ok(()),
        }
    }

    /// The default author and settings this wizard would save.
    fn build(&self, cx: &gpui::App) -> Option<(PersonRecord, AppSettings)> {
        let mut settings = AppSettings {
            setup_status: SetupStatus::Completed,
            letterhead_mode: LetterheadMode::ComputerGenerated,
            department_line: "DEPARTMENT OF THE AIR FORCE".into(),
            date_format: self.date_format,
            ..self.base_settings.clone()
        };
        let person = match self.path {
            SetupPath::Cadet => {
                let squadron = CadetSquadron::get(self.squadron?)?;
                let profile = CadetProfile {
                    first_name: self.text(&self.first_name, cx),
                    middle_initial: self.opt_text(&self.middle_initial, cx),
                    last_name: self.text(&self.last_name, cx),
                    class_year: self.class_year?,
                    squadron: squadron.number,
                    email: self.opt_text(&self.email, cx),
                    phone: self.opt_text(&self.phone, cx),
                };
                settings.organization_line = USAFA_ORGANIZATION_LINE.into();
                settings.show_seal = true;
                settings.default_unit_seal_path = Some(squadron.seal_key());
                profile.to_person(Utc::now().date_naive())?
            }
            SetupPath::General => {
                let rank_raw = self.text(&self.rank, cx);
                let (rank, custom_rank) = if rank_raw.is_empty() {
                    (Rank::Civilian, None)
                } else if let Some(parsed) = Rank::parse(&rank_raw) {
                    (parsed, None)
                } else {
                    (Rank::Civilian, Some(rank_raw))
                };
                settings.organization_line = self.text(&self.letterhead_org, cx).to_uppercase();
                // A previous cadet preset's squadron patch never leaks into a general profile.
                if settings
                    .default_unit_seal_path
                    .as_deref()
                    .is_some_and(|k| CadetSquadron::from_seal_key(k).is_some())
                {
                    settings.default_unit_seal_path = None;
                }
                PersonRecord {
                    id: Uuid::new_v4(),
                    first_name: self.text(&self.first_name, cx),
                    middle_initial: self.opt_text(&self.middle_initial, cx),
                    last_name: self.text(&self.last_name, cx),
                    suffix: None,
                    rank,
                    custom_rank,
                    branch: self.branch,
                    credentials: None,
                    duty_title: self.text(&self.duty_title, cx),
                    org_symbol: self.text(&self.org_symbol, cx).to_uppercase(),
                    org_name: self.opt_text(&self.org_name, cx),
                    street_address: None,
                    city_state_zip: None,
                    dsn_phone: self.opt_text(&self.phone, cx),
                    comm_phone: None,
                    email: self.opt_text(&self.email, cx),
                    is_default_author: true,
                    use_count: 0,
                    last_used_at: Some(Utc::now()),
                }
            }
        };
        let mut person = person;
        if let Some(prev) = &self.existing {
            person.id = prev.id;
            person.use_count = prev.use_count;
            person.suffix = prev.suffix.clone();
            if self.path == SetupPath::General {
                person.credentials = prev.credentials.clone();
                person.street_address = prev.street_address.clone();
                person.city_state_zip = prev.city_state_zip.clone();
                // A commercial-only number that was pre-filled unchanged stays commercial.
                if prev.dsn_phone.is_none() && person.dsn_phone == prev.comm_phone {
                    person.comm_phone = person.dsn_phone.take();
                }
            }
        }
        Some((person, settings))
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        match self.build(cx) {
            Some((person, settings)) => cx.emit(SetupWizardEvent::Finished {
                person: Box::new(person),
                settings,
            }),
            None => {
                self.error = Some("Some required details are missing — go back and check each step.".into());
                cx.notify();
            }
        }
    }

    // -----------------------------------------------------------------------
    // Rendering
    // -----------------------------------------------------------------------

    fn render_welcome(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let preview_patches = [4u8, 21, 33].map(|n| {
            let key = CadetSquadron::get(n).map(|s| s.seal_key());
            crate::seal::load_cached(key.as_deref())
        });
        let card = |id: &'static str, title: &'static str, body: &'static str| {
            div()
                .id(id)
                .flex_1()
                .min_w(px(240.0))
                .p_4()
                .rounded(px(10.0))
                .bg(t.bg_panel)
                .border_1()
                .border_color(t.border)
                .hover(move |s| s.border_color(t.accent).bg(t.bg_hover))
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child(title),
                )
                .child(div().text_xs().text_color(t.text_muted).child(body))
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_primary)
                            .child("Welcome to MFR Studio"),
                    )
                    .child(div().text_xs().text_color(t.text_muted).child(
                        "Set up your signature block, office symbol, and letterhead once — every new memo is filled in for you. Nothing is filled in until you do.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        card(
                            "setup-path-cadet",
                            "I'm a USAFA cadet",
                            "One-click preset: enter your name, class year, and squadron. Your cadet grade, CS office symbol, Academy letterhead, and squadron patch (top right) are set up for you.",
                        )
                        .child(
                            div()
                                .mt_1()
                                .flex()
                                .gap_2()
                                .children(preview_patches.into_iter().flatten().map(|image| {
                                    div()
                                        .size(px(40.0))
                                        .p(px(2.0))
                                        .rounded(px(6.0))
                                        .bg(t.paper_bg)
                                        .child(img(image).size_full())
                                })),
                        )
                        .child(
                            div()
                                .mt_auto()
                                .pt_1()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.accent)
                                .child("Use cadet preset →"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.choose_path(SetupPath::Cadet, cx))),
                    )
                    .child(
                        card(
                            "setup-path-general",
                            "Airman, Guardian, or civilian",
                            "Enter your rank, service, duty title, office symbol, and your organization's letterhead.",
                        )
                        .child(
                            div()
                                .mt_auto()
                                .pt_1()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.accent)
                                .child("Set up my profile →"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.choose_path(SetupPath::General, cx))),
                    ),
            )
            .child(div().text_xs().text_color(t.text_muted).child(
                "You can change any of this later in Settings (Cmd/Ctrl+,).",
            ))
            .into_any_element()
    }

    fn render_name_row(&self) -> gpui::Div {
        let t = self.theme;
        div()
            .flex()
            .gap_2()
            .child(labeled(div().flex_1().min_w_0(), "First name", &self.first_name, t))
            .child(labeled(div().w(px(64.0)).flex_none(), "MI", &self.middle_initial, t))
            .child(labeled(div().flex_1().min_w_0(), "Last name", &self.last_name, t))
    }

    fn render_contact_rows(&self, phone_label: &'static str) -> gpui::Div {
        let t = self.theme;
        div()
            .flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(field_label("Email", t))
                    .child(input_box(t).child(self.email.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(field_label(phone_label, t))
                    .child(input_box(t).child(self.phone.clone())),
            )
    }

    fn render_cadet_details(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let today = Utc::now().date_naive();
        let selected_sq = self.squadron.and_then(CadetSquadron::get);
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(section_card(t, "Your name", "As it appears in your official records.").child(self.render_name_row()))
            .child(
                section_card(t, "Class year", "Sets your cadet grade (C1C–C4C). Re-run setup each June to update it.").child(
                    div().flex().flex_wrap().gap_2().children(
                        current_cadet_classes(today).into_iter().map(|(year, rank)| {
                            let active = self.class_year == Some(year);
                            choice_pill(
                                SharedString::from(format!("setup-class-{year}")),
                                format!("Class of {year} · {}", rank.abbreviation()),
                                active,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.class_year = Some(year);
                                this.error = None;
                                cx.notify();
                            }))
                        }),
                    ),
                ),
            )
            .child(
                section_card(t, "Squadron", "Type it or pick your patch — it goes on the top right of your letterhead.")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(div().flex_1().min_w_0().child(input_box(t).child(self.squadron_query.clone())))
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if selected_sq.is_some() { t.success } else { t.text_muted })
                                    .child(match selected_sq {
                                        Some(sq) => format!("✓ {} · {}", sq.office_symbol(), sq.nickname),
                                        None => "No squadron selected".into(),
                                    }),
                            ),
                    )
                    .child(
                        div().flex().flex_wrap().gap(px(6.0)).children(CADET_SQUADRONS.iter().map(|sq| {
                            let n = sq.number;
                            let active = self.squadron == Some(n);
                            let key = sq.seal_key();
                            div()
                                .id(SharedString::from(format!("setup-sq-{n}")))
                                .w(px(64.0))
                                .p(px(3.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(if active { t.accent } else { t.border })
                                .bg(if active { t.accent.opacity(0.14) } else { t.bg_input })
                                .hover(move |s| s.border_color(t.accent))
                                .cursor_pointer()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .size(px(44.0))
                                        .p(px(2.0))
                                        .rounded(px(4.0))
                                        .bg(t.paper_bg)
                                        .children(crate::seal::load_cached(Some(&key)).map(|image| img(image).size_full())),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(if active { t.accent } else { t.text_muted })
                                        .child(format!("{n:02}")),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.squadron = Some(n);
                                    this.error = None;
                                    cx.notify();
                                }))
                        })),
                    ),
            )
            .child(
                section_card(t, "Contact (optional)", "Used in the closing point-of-contact paragraph.")
                    .child(self.render_contact_rows("Phone")),
            )
            .into_any_element()
    }

    fn render_general_identity(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let labeled = |label: &'static str, input: &Entity<TextInput>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(field_label(label, t))
                .child(input_box(t).child(input.clone()))
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                section_card(t, "Your name and rank", "As it appears in your official records.")
                    .child(self.render_name_row())
                    .child(labeled("Rank", &self.rank))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Service", t))
                            .child(div().flex().flex_wrap().gap_2().children(BRANCHES.iter().enumerate().map(
                                |(i, b)| {
                                    let b = *b;
                                    choice_pill(
                                        SharedString::from(format!("setup-branch-{i}")),
                                        b.as_str(),
                                        self.branch == b,
                                        t,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.branch = b;
                                        cx.notify();
                                    }))
                                },
                            ))),
                    ),
            )
            .child(
                section_card(t, "Your office", "Fills FROM: and your signature block.")
                    .child(labeled("Duty title", &self.duty_title))
                    .child(labeled("Office symbol (required)", &self.org_symbol))
                    .child(labeled("Organization name", &self.org_name)),
            )
            .child(
                section_card(t, "Contact (optional)", "Used in the closing point-of-contact paragraph.")
                    .child(self.render_contact_rows("DSN phone")),
            )
            .into_any_element()
    }

    fn render_general_letterhead(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                section_card(
                    t,
                    "Letterhead",
                    "Line 1 is DEPARTMENT OF THE AIR FORCE; line 2 is your organization (AFH 33-337 p. 163).",
                )
                .child(input_box(t).child(self.letterhead_org.clone()))
                .child(div().text_xs().text_color(t.text_muted).child(
                    "A unit seal for the top right can be uploaded later in Settings → Defaults & Header.",
                )),
            )
            .child(
                section_card(t, "Date format", "Used for new memorandums (AFH 33-337 p. 164).").child(
                    div().flex().flex_wrap().gap_2().children(
                        [
                            (DateFormat::MilitaryLong, "15 October 2026"),
                            (DateFormat::MilitaryShort, "15 Oct 26"),
                            (DateFormat::Civilian, "October 15, 2026"),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (fmt, label))| {
                            choice_pill(
                                SharedString::from(format!("setup-date-{i}")),
                                label,
                                self.date_format == fmt,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.date_format = fmt;
                                cx.notify();
                            }))
                        }),
                    ),
                ),
            )
            .into_any_element()
    }

    fn render_signature_preview(&self, title: &'static str, sig: &SignatureBlock) -> gpui::Div {
        let t = self.theme;
        let mut lines = vec![sig.name_line.clone(), sig.title_or_office_line.clone()];
        lines.extend(sig.organization_line.clone());
        div()
            .flex_1()
            .min_w(px(220.0))
            .flex()
            .flex_col()
            .gap_1()
            .child(field_label(title, t))
            .child(
                div()
                    .p_3()
                    .rounded(px(6.0))
                    .bg(t.paper_bg)
                    .border_1()
                    .border_color(t.border)
                    .text_color(t.paper_ink)
                    .font_family(crate::platform::fonts::serif())
                    .text_sm()
                    .flex()
                    .flex_col()
                    .children(lines.into_iter().filter(|l| !l.trim().is_empty()).map(|l| div().child(l))),
            )
    }

    fn render_review(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let Some((person, settings)) = self.build(cx) else {
            return div()
                .text_xs()
                .text_color(t.error)
                .child("Some required details are missing — go back and check each step.")
                .into_any_element();
        };
        let unit_seal = crate::seal::load_cached(settings.default_unit_seal_path.as_deref());
        let mfr = person.to_signature_block(DocumentKind::MfrSeparatePage);
        let memo = person.to_signature_block(DocumentKind::OfficialMemo);
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_3()
                .child(div().w(px(130.0)).flex_none().text_xs().text_color(t.text_muted).child(label))
                .child(div().flex_1().min_w_0().text_xs().text_color(t.text_primary).child(value))
        };
        let contact = [person.email.clone(), person.dsn_phone.clone(), person.comm_phone.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                section_card(t, "Letterhead", "Page 1 of every new memorandum.").child(
                    div()
                        .p_3()
                        .rounded(px(6.0))
                        .bg(t.paper_bg)
                        .border_1()
                        .border_color(t.border)
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div().size(px(44.0)).flex_none().when(settings.show_seal, |el| {
                                el.child(
                                    img(crate::seal::seal_image(settings.default_custom_seal_path.as_deref()))
                                        .size_full(),
                                )
                            }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .items_center()
                                .text_color(t.paper_ink)
                                .font_family(crate::platform::fonts::letterhead())
                                .child(div().text_sm().font_weight(FontWeight::BOLD).child(settings.department_line.clone()))
                                .child(div().text_xs().font_weight(FontWeight::BOLD).child(settings.organization_line.clone())),
                        )
                        .child(
                            div()
                                .size(px(44.0))
                                .flex_none()
                                .children(unit_seal.map(|image| img(image).size_full())),
                        ),
                ),
            )
            .child(
                section_card(t, "Signature blocks", "Filled in automatically for the document type.").child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3()
                        .child(self.render_signature_preview("Memorandum for Record", &mfr))
                        .child(self.render_signature_preview("Official Memorandum", &memo)),
                ),
            )
            .child(
                section_card(t, "Your default author", "Saved to your People list and used for new memos.")
                    .child(row("Name", person.display_rank_and_name()))
                    .child(row("FROM: office symbol", person.to_origin_address().org_symbol))
                    .when_some(person.city_state_zip.clone(), |el, c| el.child(row("City line", c)))
                    .child(row("Contact", if contact.is_empty() { "—".into() } else { contact }))
                    .child(row(
                        "Date format",
                        mfr_core::format_date(Utc::now().date_naive(), settings.date_format),
                    )),
            )
            .into_any_element()
    }
}

/// A text input with a small caption above it.
fn labeled(container: gpui::Div, label: &'static str, input: &Entity<TextInput>, t: Theme) -> gpui::Div {
    container
        .flex()
        .flex_col()
        .gap_1()
        .child(field_label(label, t))
        .child(input_box(t).child(input.clone()))
}

impl Render for SetupWizard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let steps = self.steps();
        let step_idx = steps.iter().position(|s| *s == self.step).unwrap_or(0);
        let on_welcome = self.step == Step::Welcome;
        let title = match self.step {
            Step::Welcome => "Set up MFR Studio",
            Step::CadetDetails => "USAFA cadet preset",
            Step::GeneralIdentity => "About you",
            Step::GeneralLetterhead => "Your letterhead",
            Step::Review => "Review and finish",
        };
        let body = match self.step {
            Step::Welcome => self.render_welcome(cx),
            Step::CadetDetails => self.render_cadet_details(cx),
            Step::GeneralIdentity => self.render_general_identity(cx),
            Step::GeneralLetterhead => self.render_general_letterhead(cx),
            Step::Review => self.render_review(cx),
        };

        div()
            .id("setup-backdrop")
            .absolute()
            .inset_0()
            .p(px(20.0))
            .bg(t.backdrop())
            .occlude()
            .flex()
            .justify_center()
            .items_center()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if this.step == Step::Welcome => cx.emit(SetupWizardEvent::Later),
                    "escape" => this.back(cx),
                    "enter" if this.step != Step::Welcome => this.next(cx),
                    _ => {}
                }
            }))
            .child(
                div()
                    .id("setup-dialog")
                    .w(px(780.0))
                    .max_w_full()
                    // The welcome step fits its content; form steps keep a stable height.
                    .when(!on_welcome, |d| d.h(px(640.0)))
                    .max_h_full()
                    .bg(t.bg_elevated)
                    .border_1()
                    .border_color(t.border_strong())
                    .rounded(px(10.0))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    // Header with step indicator.
                    .child(
                        div()
                            .px_5()
                            .py_3()
                            .border_b_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child(title),
                            )
                            .when(!on_welcome, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .children((1..steps.len()).map(|i| {
                                            div()
                                                .w(px(22.0))
                                                .h(px(4.0))
                                                .rounded_full()
                                                .bg(if i <= step_idx { t.accent } else { t.border })
                                        }))
                                        .child(
                                            div()
                                                .ml_1()
                                                .text_xs()
                                                .text_color(t.text_muted)
                                                .child(format!("Step {step_idx} of {}", steps.len() - 1)),
                                        ),
                                )
                            }),
                    )
                    .when_some(self.error.clone(), |el, msg| {
                        el.child(
                            div()
                                .px_5()
                                .py_2()
                                .bg(t.error.opacity(0.12))
                                .border_b_1()
                                .border_color(t.error.opacity(0.35))
                                .text_xs()
                                .text_color(t.error)
                                .child(msg),
                        )
                    })
                    .child(
                        div()
                            .id("setup-body-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_5()
                            .child(body),
                    )
                    // Footer: Set up later on the left, Back / Continue on the right.
                    .child(
                        div()
                            .px_5()
                            .py(px(10.0))
                            .bg(t.bg_panel)
                            .border_t_1()
                            .border_color(t.border_subtle())
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                secondary_button("setup-later", "Set up later", t)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SetupWizardEvent::Later))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when(!on_welcome, |el| {
                                        el.child(
                                            secondary_button("setup-back", "Back", t)
                                                .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
                                        )
                                        .child(
                                            primary_button(
                                                "setup-next",
                                                if self.step == Step::Review { "Finish setup" } else { "Continue" },
                                                t,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                                        )
                                    }),
                            ),
                    ),
            )
    }
}
