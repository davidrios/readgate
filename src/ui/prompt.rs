//! The prompt: one question at a time, from the question loop. It posts
//! a notification, and its click opens the window with everything about
//! the reader, which asks. The tray's menu opens it too. Where nothing
//! shows notifications, the window opens straight away. An answer given
//! in a terminal, or the question's time running out, takes it down.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mitsuami::prelude::*;

use crate::server::{Hub, Question};
use crate::service::{Answer, GrantLength, countdown};

/// The prompt's one notification.
const NOTIFICATION: &str = "request";

/// The question being asked, and where its answer goes.
#[derive(Clone)]
struct Asking {
    question: Question,
    hub: Arc<Hub>,
}

#[derive(Clone, Copy)]
pub struct Prompt {
    asking: Signal<Option<Asking>>,
    /// The window's open: after the notification's click.
    showing: Signal<bool>,
    /// Whole seconds left, rounded up.
    remaining: Signal<u64>,
    /// How long the grant buttons allow for, by the keys held. What they
    /// say and what they do both come from it.
    length: Signal<GrantLength>,
    window: NodeRef,
}

impl Prompt {
    /// Made in the app's scope, which its notification's clicks need to
    /// outlive every window.
    pub fn new() -> Prompt {
        let prompt = Prompt {
            asking: signal(None),
            showing: signal(false),
            remaining: signal(0),
            length: signal(GrantLength::default()),
            window: node_ref(),
        };
        follow_held_keys(prompt.length);
        on_notification_activated(move |id| {
            if id == NOTIFICATION {
                prompt.show();
            }
        });
        prompt
    }

    /// The question being asked, if one is.
    pub fn question(self) -> Option<String> {
        self.asking.get().map(|a| a.question.request.title)
    }

    /// Opens the window, or brings it forward, while a question is asked.
    pub fn show(self) {
        if self.asking.get_untracked().is_some() {
            self.showing.set(true);
            self.window.present();
        }
    }

    fn asking_id(self) -> Option<u64> {
        self.asking.get_untracked().map(|a| a.question.id)
    }

    /// Asks the user `question`; the answer goes to `hub`.
    pub fn ask(self, question: Question, hub: Arc<Hub>) {
        let id = question.id;
        let deadline = question.request.deadline;
        let notification = Notification::new(question.request.title.clone())
            .body(format!("{}\nClick to see who's asking, and answer.", question.request.summary))
            .id(NOTIFICATION);
        self.asking.set(Some(Asking { question, hub }));
        // The countdown shows; the question loop is what times out.
        let remaining = self.remaining;
        spawn_local(async move {
            while self.asking_id() == Some(id) {
                let left = deadline.saturating_duration_since(Instant::now());
                remaining.set(left.as_secs() + u64::from(left.subsec_nanos() > 0));
                // Wake when the shown number changes.
                sleep(match left - Duration::from_secs(left.as_secs()) {
                    Duration::ZERO => Duration::from_secs(1),
                    fraction => fraction,
                })
                .await;
            }
        });
        spawn_local(async move {
            if let Err(e) = notify(notification).await {
                // Nothing to show it (or they're turned off): ask in the window.
                eprintln!("readgate: no notification ({e}), showing the window");
                if self.asking_id() == Some(id) {
                    self.show();
                }
            }
        });
    }

    /// Takes question `id` down: it was answered, here or elsewhere, or
    /// its time ran out.
    pub fn withdraw(self, id: u64) {
        if self.asking_id() == Some(id) {
            self.clear();
        }
    }

    fn clear(self) {
        // First: closing the window would deny the question still asked.
        self.asking.set(None);
        self.showing.set(false);
        withdraw_notification(NOTIFICATION);
    }

    fn answer(self, answer: Answer) {
        if let Some(asking) = self.asking.get_untracked() {
            asking.hub.answer(asking.question.id, answer);
            self.clear();
        }
    }

    /// The window, which follows the question being asked.
    pub fn window(self) -> Window {
        Window::new("readgate")
            // As tall as what it shows: the details scroll past a cap.
            .size(WindowSize::FitHeight(560.0))
            .open(self.showing)
            .node_ref(self.window)
            // Closing it is a no.
            .on_close_request(move || self.answer(Answer::Deny))
            .content(move || self.content())
    }

    fn content(self) -> impl View {
        let request = move || self.asking.get().map(|a| a.question.request);
        let title = move || request().map(|r| r.title).unwrap_or_default();
        let details = move || request().map(|r| r.details).unwrap_or_default();
        let can_grant = move || request().is_some_and(|r| r.grant.is_some());
        let has_choices = move || request().is_some_and(|r| !r.grant_choices.is_empty());
        let scope = move || {
            let Some(parent) = request().and_then(|r| r.grant) else { return String::new() };
            let length = self.length.get();
            let mut scope = format!(
                "Allow for {} also allows this file to {parent} and whatever it starts, without asking, for the \
                 next {}.",
                length.label(),
                length.next_phrase()
            );
            if has_choices() {
                scope.push_str(" Its menu allows it to a program further up instead, past the shells.");
            }
            if FOLLOWS_HELD_KEYS {
                scope.push_str(" Hold Shift for 10 minutes, or Ctrl+Shift for 30.");
            }
            scope
        };
        let allow_for = move || format!("Allow for {}", self.length.get().label());
        let grant = move || self.answer(Answer::AllowFor(self.length.get_untracked()));
        // Without the time, which the button over the menu says: a title
        // that changes with the keys would close the open menu.
        let choices = move || {
            request()
                .map(|r| r.grant_choices)
                .unwrap_or_default()
                .into_iter()
                .map(|c| {
                    MenuItem::new(format!("Allow {}", c.label))
                        .on_select(move || self.answer(Answer::AllowForTo(c.at, self.length.get_untracked())))
                })
                .collect::<Vec<_>>()
        };
        let remaining = self.remaining;
        view! {
            <Column padding=Spacing::Xl gap=Spacing::Lg grow=1.0>
                <Text text_style=TextStyle::Headline selectable=true>{title}</Text>
                // Up to a cap, then scrolled: the buttons stay in view
                // however long the details are. Selectable, to copy a
                // path or a pid.
                <ScrollView max_height=400>
                    <Text selectable=true>{details}</Text>
                </ScrollView>
                <Row gap=Spacing::Sm align=Align::Center>
                    <Text grow=1.0 text_style=TextStyle::Caption>
                        {move || format!("Denies in {}", countdown(remaining.get()))}
                    </Text>
                    // No default button: Return shouldn't allow by
                    // accident.
                    <Button role=ButtonRole::Cancel @click=move || self.answer(Answer::Deny)>"Deny"</Button>
                    // The parent's grant, and, when there are programs
                    // further up, theirs in its menu.
                    <Show when=move || can_grant() && !has_choices()>
                        <Button @click=grant>{allow_for}</Button>
                    </Show>
                    <Show when=move || can_grant() && has_choices()>
                        <SplitButton on_click=grant menu_with=choices>{allow_for}</SplitButton>
                    </Show>
                    <Button @click=move || self.answer(Answer::Allow)>"Allow"</Button>
                </Row>
                <Show when=can_grant>
                    <Text text_style=TextStyle::Caption>{scope}</Text>
                </Show>
            </Column>
        }
    }
}

/// Whether [`follow_held_keys`] does anything here.
const FOLLOWS_HELD_KEYS: bool = cfg!(target_os = "linux");

/// Keeps `length` at what the keys held pick. mitsuami has no signal for
/// held keys, so this asks GDK's keyboard, which follows them while one of
/// the app's windows has the focus.
#[cfg(target_os = "linux")]
fn follow_held_keys(length: Signal<GrantLength>) {
    use mitsuami::gtk::gtk::gdk::{self, prelude::*};

    let keyboard = gdk::Display::default().and_then(|d| d.default_seat()).and_then(|s| s.keyboard());
    let Some(keyboard) = keyboard else { return };
    keyboard.connect_modifier_state_notify(move |keyboard| {
        let held = keyboard.modifier_state();
        let picked = GrantLength::held(
            held.contains(gdk::ModifierType::SHIFT_MASK),
            held.contains(gdk::ModifierType::CONTROL_MASK),
        );
        if length.get_untracked() != picked {
            length.set(picked);
        }
    });
}

#[cfg(not(target_os = "linux"))]
fn follow_held_keys(_: Signal<GrantLength>) {}
