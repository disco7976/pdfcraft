//! Help ▸ Check for updates and the check at start, through `craft_update`: the flow itself is its
//! `Updater`; this module feeds it the app's unsaved-work facts and carries out what it asks for,
//! and shows the outcome of a check in `UpdateCheckDialog` on the app's `DialogHost`.

// PLAN: `craft::update` needs the `update` feature of the craft facade in crates/ui-egui/Cargo.toml (pdf-hub-w1, L-206).
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::dialog::DialogResult;
#[cfg(not(target_arch = "wasm32"))]
use craft::update::stack_dialogs::{CheckChoice, UpdateCheckDialog};
#[cfg(not(target_arch = "wasm32"))]
use craft::update::updater::{Action, Status};

use crate::PdfCraftApp;

/// Where every SXPDF release is listed: the releases of the repository [`crate::UPDATE_APP`]
/// checks, never upstream's, so Download can't hand a customer a PdfCraft installer.
pub const RELEASES_PAGE: &str = "https://github.com/disco7976/pdfcraft/releases";

/// What went wrong with a check or an update, in the interface language, for craft-update's English
/// `why`. The log keeps `why` itself; one this doesn't know is worded in general.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn reason(why: &str) -> String {
    use craft::update::signed::{NOT_OURS, UNSIGNED};
    let has = |parts: &[&str]| parts.iter().any(|part| why.contains(part));
    let text = if has(&[UNSIGNED]) {
        tl!("This version can't be installed automatically because it has no signature. Use Download instead.")
    } else if has(&[NOT_OURS]) {
        tl!("The update didn't pass SXPDF's signature check, so it wasn't installed.")
    } else if has(&["published checksum", "bytes, but the release lists"]) {
        tl!("The downloaded file is damaged. Try again.")
    } else if has(&["Is the disk full"]) {
        tl!("The download couldn't be saved. Check that the disk has free space, then try again.")
    } else if has(&["another installation is in progress"]) {
        tl!("Windows is busy with another installation. Wait for it to finish, then try again.")
    } else if has(&["administrator permission"]) || why == "cancelled" {
        tl!("Windows didn't get permission to install, so nothing was changed.")
    } else if has(&["was still running"]) {
        tl!("SXPDF didn't close in time, so the update wasn't installed. Close every SXPDF window, then try again.")
    } else if has(&["can't tell which copy", "can't be sure which copy", "could not confirm who this app", "both your account and everyone"]) {
        tl!("Windows lists more than one SXPDF installation, so it isn't clear which one to update. Use Download instead.")
    } else if why == "paused" || has(&["couldn't reach", "couldn't connect", "couldn't fetch"]) {
        tl!("The update server can't be reached. Check the internet connection, then try again.")
    } else {
        tl!("Something went wrong. Try again, or use Download to install it yourself.")
    };
    text.to_string()
}

impl PdfCraftApp {
    /// Whether the app asks for a newer release on its first frame (off until the desktop app turns it on).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_startup_update_check(&mut self, on: bool) {
        self.startup_check = on;
    }

    /// Help ▸ Check for updates: ask for the latest release. The result dialog opens while the
    /// updater's status is not idle ([`Self::update_logic`]).
    pub fn check_for_updates(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.updater.check_now();
        #[cfg(target_arch = "wasm32")]
        self.open_url(RELEASES_PAGE);
    }

    /// One frame of the update flow, before the dialog host runs: starts the checks, drives the
    /// startup prompt, shows the result of a check and carries out what they ask for.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn update_logic(&mut self, ctx: &egui::Context) {
        self.updater.tick(ctx);
        // Settled on the first frame: a preference turned on later waits for the next start.
        if std::mem::take(&mut self.startup_check) && self.update_check_at_start {
            self.updater.check_at_start();
        }
        // Answer any closed check-result dialog before `show_update_check`, so dismissing or
        // restarting does not immediately reopen the dialog while `status` is still non-idle.
        let dirty: Vec<usize> = (0..self.views.len()).filter(|&i| self.has_unsaved_work(i)).collect();
        self.answer_update_check(ctx, dirty.is_empty());
        self.show_update_check(ctx);

        // The restart helper is scheduled before the app closes, so no update starts over unsaved work.
        let can_save = dirty.iter().all(|&i| self.saves_in_place(i));
        match self.updater.run_with_save(&mut self.dialogs, dirty.is_empty(), can_save) {
            Action::OpenUrl(url) => self.open_url(&url),
            Action::Close => {
                self.request_quit(ctx);
            }
            // `None`, and any later action this app doesn't know: nothing to do this frame.
            _ => {}
        }
        if self.updater.take_save_request() {
            let mut saved = true;
            for &i in &dirty {
                saved &= self.save_view(ctx, i, crate::editing::SaveTarget::InPlace);
            }
            if !saved {
                // The save path has told the user why.
                self.updater.save_stopped(None);
            }
        }
    }

    /// Without an updater the web build has nothing to run.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn update_logic(&mut self, _ctx: &egui::Context) {}

    /// Whether tab `index` saves in place without a question: it has a path that is no mail
    /// temporary copy and none read back from a recovery sidecar.
    #[cfg(not(target_arch = "wasm32"))]
    fn saves_in_place(&self, index: usize) -> bool {
        let Some(view) = self.views.get(index) else { return false };
        let path = self.session.get(view.id).and_then(|d| d.path.as_deref());
        path.is_some_and(|p| !craft::dialogs::save::is_mail_temp_copy(std::path::Path::new(p))) && !self.recovered_paths.contains(&view.id)
    }

    /// The page Download opens: the offered release's own page, where its installer and portable
    /// ZIP are listed with its notes, or the list of releases when that page's link is not one of
    /// this repository's release pages.
    #[cfg(not(target_arch = "wasm32"))]
    fn download_page(&self) -> String {
        let repo = crate::UPDATE_APP.repo;
        self.updater
            .available()
            .and_then(|release| craft::update::release::safe_release_html_url(repo, &release.html_url))
            .unwrap_or_else(|| RELEASES_PAGE.to_string())
    }

    /// Keeps the check-result dialog on the host while the updater has something to report, and
    /// feeds it.
    #[cfg(not(target_arch = "wasm32"))]
    fn show_update_check(&mut self, ctx: &egui::Context) {
        if matches!(self.updater.status(), Status::Idle) {
            if self.dialogs.is_open::<UpdateCheckDialog>() {
                self.dialogs.cancel::<UpdateCheckDialog>(ctx);
                let _ = self.dialogs.take::<UpdateCheckDialog>();
            }
            return;
        }
        if !self.dialogs.is_open::<UpdateCheckDialog>() {
            self.dialogs.open(UpdateCheckDialog::new(env!("CARGO_PKG_VERSION")).for_app(&crate::UPDATE_APP));
        }
        let status = match self.updater.status().clone() {
            Status::Failed(why) => Status::Failed(reason(&why)),
            Status::InstallFailed(why) => Status::InstallFailed(reason(&why)),
            status => status,
        };
        let (installing, message) = (self.updater.is_installing(), self.updater.status_message());
        if let Some(dialog) = self.dialogs.get_mut::<UpdateCheckDialog>() {
            dialog.set_status(status);
            dialog.set_installing(installing);
            dialog.set_message(message);
        }
    }

    /// Carries out the answer to the check-result dialog. With unsaved changes Restart to Update
    /// dismisses the result and asks about them through the quit path; Cancel there leaves the
    /// update ready.
    #[cfg(not(target_arch = "wasm32"))]
    fn answer_update_check(&mut self, ctx: &egui::Context, clean: bool) {
        let choice = match self.dialogs.take::<UpdateCheckDialog>() {
            Some(DialogResult::Ok(choice)) => choice,
            // The dialog host sends Cancel when it closes a dialog from outside (for example,
            // Escape). Consume it as Close so the last non-idle status doesn't reopen it.
            Some(DialogResult::Cancel) => CheckChoice::Close,
            _ => return,
        };
        match choice {
            CheckChoice::Close => self.updater.dismiss_status(),
            CheckChoice::CheckNow | CheckChoice::CheckAgain => self.updater.check_now(),
            CheckChoice::Update => {
                self.updater.request_install(clean);
            }
            CheckChoice::Download => {
                let url = self.download_page();
                self.open_url(&url);
            }
            CheckChoice::RestartToUpdate if clean => self.updater.restart_to_update(),
            CheckChoice::RestartToUpdate => {
                self.updater.dismiss_status();
                self.request_quit(ctx);
            }
            _ => {}
        }
    }
}
