//! Standards ▸ Save as PDF/X, Save as PDF/UA, and Print Production ▸ Preflight: one dialog that
//! checks the active document against a profile, lists what it finds and, where the profile can
//! fix something, fixes it. Like the PDF/A dialog, it reports what SXPDF's own checks found and
//! never claims a validator's result.

use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, Show as _, ShowCollection as _, ShowContainer as _, WordSetCx as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::form::Field;
use craft::ui::list::{Finding, Findings, FindingsList, FindingsSummary, FindingsWords, Severity};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::pickers::Select;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::Ui;
use pdfcraft_engine::printcheck::{FAIL_PPI, MIN_BLEED_MM, WARN_PPI};

use crate::PdfCraftApp;

/// What a check is run against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Profile {
    /// Image resolution, bleed, trim boxes, fonts and the output intent, for a print shop.
    #[default]
    Print,
    PdfX4,
    PdfA2b,
    PdfUa,
}

impl Profile {
    fn label(self) -> String {
        match self {
            Profile::Print => tl!("Ready for print").to_string(),
            Profile::PdfX4 => "PDF/X-4".into(),
            Profile::PdfA2b => "PDF/A-2b".into(),
            Profile::PdfUa => tl!("PDF/UA (accessibility)").to_string(),
        }
    }
}

/// Which of the three entry points opened the dialog: it decides the title, whether the profile
/// can be changed and what the accepting button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    SaveAsPdfX,
    SaveAsPdfUa,
    Preflight,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ProfileForm {
    profile: Profile,
}

/// One line of a check's result, already worded in the interface's language.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    severity: Severity,
    text: String,
    detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Check,
    Fix,
    OpenAccessibility,
}

pub(crate) struct ChecksDialog {
    id: DialogId,
    purpose: Purpose,
    form: ProfileForm,
    declared: String,
    /// The last check; `None` until one runs and after the profile changes.
    lines: Option<Vec<Line>>,
    /// Whether the last check found something the accepting button can fix.
    fixable: bool,
    action: Option<Action>,
}

const KEY: &str = "checks";

fn errors(lines: &[Line]) -> usize {
    lines.iter().filter(|l| l.severity == Severity::Error).count()
}

/// A standards issue as a line. The wording is translated and the document's own name put in after.
fn issue_line(i: &pdfcraft_engine::pdfa::Issue, clause_prefix: &str) -> Line {
    let page = i.page.map(|p| crate::i18n::fmt(tl!(" (page {p})"), &[("p", &(p + 1).to_string())])).unwrap_or_default();
    let fix = if i.fixable { tl!("Fixable here").to_string() } else { tl!("Not fixable here").to_string() };
    let detail = if i.clause.is_empty() { fix } else { format!("{clause_prefix} {} · {fix}", i.clause) };
    Line { severity: Severity::Error, text: format!("{}{page}", i.said(&crate::i18n::words)), detail }
}

impl PdfCraftApp {
    fn checks_declared(&self) -> String {
        let declared = self.active_ids().and_then(|(_, id)| self.session.get(id)).map(|d| d.standards()).unwrap_or_default();
        let mut standards: Vec<String> = declared.pdfa.iter().map(|(p, c)| format!("PDF/A-{p}{}", c.to_lowercase())).collect();
        standards.extend(declared.pdfua.map(|p| format!("PDF/UA-{p}")));
        if let Some(x) = self.active_ids().and_then(|(_, id)| self.session.get(id)).and_then(|d| d.pdfx_version()) {
            standards.push(x);
        }
        if standards.is_empty() { tl!("none").to_string() } else { standards.join(", ") }
    }

    fn open_checks(&mut self, purpose: Purpose, profile: Profile) {
        let dialog = ChecksDialog {
            id: dialog_id(KEY),
            purpose,
            form: ProfileForm { profile },
            declared: self.checks_declared(),
            lines: None,
            fixable: false,
            action: Some(Action::Check),
        };
        crate::dialogs::host::open(self, dialog);
    }

    /// Standards ▸ Save as PDF/X.
    pub(crate) fn open_pdfx(&mut self) {
        self.open_checks(Purpose::SaveAsPdfX, Profile::PdfX4);
    }

    /// Standards ▸ Save as PDF/UA.
    pub(crate) fn open_pdfua(&mut self) {
        self.open_checks(Purpose::SaveAsPdfUa, Profile::PdfUa);
    }

    /// Print Production ▸ Preflight and Standards ▸ Preflight.
    pub(crate) fn open_preflight(&mut self) {
        let profile = self.preflight_profile;
        self.open_checks(Purpose::Preflight, profile);
    }

    /// The active document checked against `profile`: what is wrong, and whether the dialog's fix
    /// can change any of it.
    fn run_check(&self, profile: Profile) -> (Vec<Line>, bool) {
        let Some(doc) = self.active_ids().and_then(|(_, id)| self.session.get(id)) else { return (Vec::new(), false) };
        match profile {
            Profile::PdfX4 => {
                let issues = doc.pdfx_verify();
                (issues.iter().map(|i| issue_line(i, "ISO 15930-7")).collect(), issues.iter().any(|i| i.fixable))
            }
            Profile::PdfA2b => {
                let issues = doc.pdfa_verify(pdfcraft_engine::pdfa::Level::A2b);
                (issues.iter().map(|i| issue_line(i, "ISO 19005")).collect(), false)
            }
            Profile::PdfUa => {
                let Some(report) = doc.accessibility_check(&pdfcraft_engine::a11y::Options::default()) else { return (Vec::new(), false) };
                let lines = report
                    .results
                    .iter()
                    .filter(|r| matches!(r.status, pdfcraft_engine::a11y::Status::Failed | pdfcraft_engine::a11y::Status::Manual))
                    .map(|r| {
                        let failed = r.status == pdfcraft_engine::a11y::Status::Failed;
                        Line {
                            severity: if failed { Severity::Error } else { Severity::Info },
                            text: tl!(r.rule.name()).to_string(),
                            detail: tl!(r.status.label()).to_string(),
                        }
                    })
                    .collect();
                (lines, false)
            }
            Profile::Print => (print_lines(&doc.print_readiness()), false),
        }
    }

    pub(crate) fn checks_pass(&mut self, ctx: &egui::Context) {
        let Some((purpose, profile, action)) = self.dialogs.get_mut::<ChecksDialog>().map(|d| (d.purpose, d.form.profile, d.action.take())) else {
            return;
        };
        if purpose == Purpose::Preflight {
            self.preflight_profile = profile;
        }
        let mut notice = None;
        match action {
            None => return,
            Some(Action::Check) => {}
            Some(Action::OpenAccessibility) => {
                self.execute(ctx, "a11y.check");
                return;
            }
            Some(Action::Fix) => match purpose {
                Purpose::SaveAsPdfX => {
                    if self.apply_edit(ctx, pdfcraft_engine::Edit::ConvertPdfX4) {
                        notice = Some(());
                    }
                }
                Purpose::SaveAsPdfUa => {
                    if self.apply_edit(ctx, pdfcraft_engine::Edit::IdentifyPdfUa) {
                        self.notify_tr("Identified the document as PDF/UA-1. Save to keep the change.");
                    }
                }
                Purpose::Preflight => {}
            },
        }
        let (lines, fixable) = self.run_check(profile);
        if notice.is_some() {
            let left = errors(&lines);
            self.notify(if left == 0 {
                tl!("SXPDF's checks now find no PDF/X-4 problems. This is not a validator result. Save to keep the changes.").to_string()
            } else {
                crate::i18n::fmt(tl!("Fixed what could be fixed; {n} problems remain"), &[("n", &left.to_string())])
            });
        }
        let declared = self.checks_declared();
        if let Some(d) = self.dialogs.get_mut::<ChecksDialog>() {
            d.lines = Some(lines);
            d.fixable = fixable;
            d.declared = declared;
        }
    }
}

/// The print-readiness report as lines in the interface's language, from its measurements rather
/// than its English messages.
fn print_lines(r: &pdfcraft_engine::printcheck::PrintReadiness) -> Vec<Line> {
    let mut out = Vec::new();
    let untrimmed = r.pages.iter().filter(|p| !p.trim_set).count();
    if untrimmed > 0 {
        out.push(Line {
            severity: Severity::Info,
            text: crate::i18n::fmt(
                tl!("{n} of {total} pages have no trim box, so their bleed can't be measured"),
                &[("n", &untrimmed.to_string()), ("total", &r.pages.len().to_string())],
            ),
            detail: tl!("Save as PDF/X sets the trim box to the visible page area").to_string(),
        });
    }
    for p in r.pages.iter().filter(|p| p.trim_set) {
        let tight = p.bleed_margin_mm.into_iter().fold(f64::INFINITY, f64::min);
        if tight < MIN_BLEED_MM {
            out.push(Line {
                severity: Severity::Warning,
                text: crate::i18n::fmt(
                    tl!("Page {p} has {mm} mm of bleed on its tightest side"),
                    &[("p", &p.page.to_string()), ("mm", &format!("{:.1}", tight.max(0.0)))],
                ),
                detail: tl!("A print shop usually wants about 3 mm").to_string(),
            });
        }
    }
    for image in &r.images {
        if image.ppi < WARN_PPI {
            let fail = image.ppi < FAIL_PPI;
            out.push(Line {
                severity: if fail { Severity::Error } else { Severity::Warning },
                text: crate::i18n::fmt(
                    tl!("Image {name} on page {p} prints at {ppi} ppi"),
                    &[("name", &image.name), ("p", &image.page.to_string()), ("ppi", &format!("{:.0}", image.ppi))],
                ),
                detail: crate::i18n::fmt(tl!("Below {ppi} ppi"), &[("ppi", &format!("{:.0}", if fail { FAIL_PPI } else { WARN_PPI }))]),
            });
        }
    }
    for font in &r.fonts_not_embedded {
        out.push(Line {
            severity: Severity::Error,
            text: crate::i18n::fmt(tl!("The font {font} isn't embedded"), &[("font", font)]),
            detail: tl!("Not fixable here").to_string(),
        });
    }
    if r.output_intents.is_empty() {
        out.push(Line {
            severity: Severity::Info,
            text: tl!("The document names no printing condition (output intent)").to_string(),
            detail: tl!("Save as PDF/X adds coated offset (FOGRA39)").to_string(),
        });
    } else if r.findings.iter().any(|f| f.id == "output-intent") {
        out.push(Line {
            severity: Severity::Warning,
            text: crate::i18n::fmt(tl!("The output intent ({list}) is a screen profile"), &[("list", &r.output_intents.join(", "))]),
            detail: tl!("Ask the print shop for its printing condition").to_string(),
        });
    }
    if r.resolution_unknown > 0 {
        out.push(Line {
            severity: Severity::Info,
            text: crate::i18n::fmt(tl!("The resolution of {n} image placements couldn't be measured"), &[("n", &r.resolution_unknown.to_string())]),
            detail: String::new(),
        });
    }
    out
}

impl StackDialog for ChecksDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let ChecksDialog { purpose, form, declared, lines, fixable, action, .. } = self;
        let purpose = *purpose;
        let before = form.profile;
        let (title, ok) = match purpose {
            Purpose::SaveAsPdfX => ("PDF/X".to_string(), tl!("Save as PDF/X-4").to_string()),
            Purpose::SaveAsPdfUa => ("PDF/UA".to_string(), tl!("Save as PDF/UA").to_string()),
            Purpose::Preflight => (tl!("Preflight").to_string(), tl!("Check").to_string()),
        };
        let found_errors = lines.as_ref().map(|l| errors(l));
        let ok_enabled = match purpose {
            Purpose::SaveAsPdfX => lines.is_none() || *fixable,
            // The claim is only written once the accessibility check fails nothing.
            Purpose::SaveAsPdfUa => found_errors == Some(0),
            Purpose::Preflight => true,
        };
        let mut extras = vec![FooterButton::new(tl!("Check again").to_string(), DialogRole::Other)];
        if purpose == Purpose::Preflight {
            extras.clear();
        }
        let out = FormDialog::new(title, Bind::bound(&mut *form))
            .ok_label(ok)
            .ok_enabled(ok_enabled)
            .accept_stays_open(true)
            .cancel_label(tl!("Close").to_string())
            .alt_resets(false)
            .extra_buttons(extras)
            .show(ui, |ui, _, f| {
                Text::new(crate::i18n::fmt(tl!("Declared conformance: {shown}"), &[("shown", declared)])).show(ui);
                if purpose == Purpose::Preflight {
                    let profiles = [Profile::Print, Profile::PdfX4, Profile::PdfA2b, Profile::PdfUa].map(|p| Entry::new(p, p.label()));
                    let caption = tl!("Check against:").to_string();
                    Field::new(caption.clone()).show(ui, |ui, _| {
                        if let Some(p) = Select::new(caption.clone(), Bind::given(f.profile), &profiles).show(ui).value().copied() {
                            f.profile = p;
                        }
                    });
                }
                if f.profile == Profile::PdfUa {
                    Text::new(
                        tl!("PDF/UA needs a tagged document that passes the accessibility check. Fix what fails there first; Save as PDF/UA then writes the identification.")
                            .to_string(),
                    )
                    .shade(Shade::Muted)
                    .show(ui);
                    if Button::new(tl!("Open the accessibility check").to_string()).show(ui).clicks > 0 {
                        *action = Some(Action::OpenAccessibility);
                    }
                }
                if f.profile == Profile::PdfX4 && purpose == Purpose::SaveAsPdfX {
                    Text::new(
                        tl!("Fixes: printing condition (coated offset FOGRA39 when none is named), PDF/X-4 identification, Trapped, trim boxes and encryption. Fonts that aren't embedded and untagged RGB colour stay for you to fix.")
                            .to_string(),
                    )
                    .shade(Shade::Muted)
                    .show(ui);
                }
                match lines.as_deref() {
                    None => {
                        Text::new(tl!("Checking…").to_string()).shade(Shade::Muted).show(ui);
                    }
                    Some([]) => {
                        Text::new(crate::i18n::fmt(
                            tl!("SXPDF's checks found no problems for {level}. This is not a validator result."),
                            &[("level", &f.profile.label())],
                        ))
                        .show(ui);
                    }
                    Some(v) => {
                        let findings: Vec<Finding> =
                            v.iter().enumerate().map(|(n, l)| Finding::new(n as u64, l.severity, l.text.clone()).detail(l.detail.clone())).collect();
                        FindingsSummary::new(&findings).show(ui);
                        FindingsList::new(tl!("Problems found").to_string()).natural_height(true).show_items(
                            ui,
                            &Findings::new(&findings),
                            &mut |key, icx| findings[*key as usize].row(&icx.words::<FindingsWords>()),
                        );
                    }
                }
                true
            });
        if form.profile != before {
            *lines = None;
            *action = Some(Action::Check);
        }
        match out.picked {
            Some(0) => *action = Some(if purpose == Purpose::Preflight { Action::Check } else { Action::Fix }),
            Some(2) => *action = Some(Action::Check),
            _ => {}
        }
        if out.accepted.is_some() {
            *action = Some(if purpose == Purpose::Preflight { Action::Check } else { Action::Fix });
            None
        } else {
            out.closed.map(|_| DialogResult::Cancel)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_with_too_little_bleed_and_a_coarse_image_are_both_reported() {
        let page = pdfcraft_engine::printcheck::PageBoxes {
            page: 1,
            media_mm: [216.0, 303.0],
            crop_mm: [216.0, 303.0],
            trim_mm: [210.0, 297.0],
            bleed_mm: [211.0, 298.0],
            trim_set: true,
            bleed_set: true,
            bleed_margin_mm: [0.5; 4],
        };
        let image = pdfcraft_engine::printcheck::DrawnImage { page: 1, name: "Im1".into(), ppi: 72.0, pixels: [100, 100], size_mm: [35.0, 35.0] };
        let report = pdfcraft_engine::printcheck::PrintReadiness {
            pages: vec![page],
            images: vec![image],
            output_intents: Vec::new(),
            fonts_not_embedded: Vec::new(),
            pdfa_issues: Vec::new(),
            findings: Vec::new(),
            resolution_unknown: 0,
        };
        let lines = print_lines(&report);
        assert!(lines.iter().any(|l| l.severity == Severity::Warning), "the bleed");
        assert!(lines.iter().any(|l| l.severity == Severity::Error), "the image");
    }

    /// Only a validator run can state conformance; this dialog reports SXPDF's own checks.
    #[test]
    fn no_check_wording_claims_conformance() {
        let source = include_str!("checks_ui.rs");
        for phrase in [concat!("conform", "s to"), concat!("now ", "conforms"), concat!("is ", "compliant")] {
            assert!(!source.contains(phrase), "a check message makes a claim only a validator run can make: {phrase}");
        }
    }
}
