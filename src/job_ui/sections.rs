//! Keep the order of work independent of the order it was submitted in.
use super::{JobSnapshot, Phase};
use crate::i18n::tr;
use gtk::{glib, prelude::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    Active,
    Attention,
    Waiting,
    Completed,
}

impl Group {
    pub(super) fn of(job: &JobSnapshot) -> Self {
        match job.phase {
            Phase::Queued => Self::Waiting,
            Phase::Running | Phase::Cancelling => Self::Active,
            Phase::Finished
                if job.completed == job.total
                    && !job.cancelled
                    && !job.interrupted_copy
                    && !job.recovery_unavailable
                    && !job.retry_archive
                    && job.undo_omitted == 0
                    && job.failed == 0
                    && job.skipped == 0 =>
            {
                Self::Completed
            }
            Phase::Finished => Self::Attention,
        }
    }
}

#[derive(Clone)]
pub(super) struct Sections {
    groups: [gtk::Box; 4],
    completed: gtk::Expander,
    idle: gtk::Box,
}

fn vertical() -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, 8)
}

impl Sections {
    pub(super) fn new(list: &gtk::Box, network: gtk::Box, recovery: gtk::Box) -> Self {
        let groups = std::array::from_fn(|_| vertical());
        let completed = gtk::Expander::builder()
            .child(&groups[Group::Completed as usize])
            .visible(false)
            .build();
        let idle = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        idle.set_halign(gtk::Align::Center);
        idle.set_margin_top(8);
        idle.set_margin_bottom(8);
        let icon = gtk::Image::from_icon_name("object-select-symbolic");
        icon.set_pixel_size(18);
        icon.add_css_class("dim-label");
        idle.append(&icon);
        let note = gtk::Label::new(Some(&tr("No operations in progress")));
        note.set_wrap(true);
        note.set_justify(gtk::Justification::Center);
        idle.append(&note);

        let section = |group: Group, text: &str| {
            let rows = &groups[group as usize];
            let heading = gtk::Label::new(Some(text));
            heading.add_css_class("heading");
            heading.set_xalign(0.);
            heading.set_wrap(true);
            rows.set_margin_bottom(10);
            rows.prepend(&heading);
            rows.set_visible(false);
            list.append(rows);
        };
        section(Group::Active, &tr("In progress"));
        list.append(&network);
        section(Group::Attention, &tr("Needs attention"));
        list.append(&recovery);
        section(Group::Waiting, &tr("Queued"));
        list.append(&completed);
        // Remote and recovery panels are populated asynchronously. Both must
        // stay mapped even when empty, so only hide the empty-state child.
        let observers = [network.observe_children(), recovery.observe_children()];
        for (model, other) in [(&observers[0], &recovery), (&observers[1], &network)] {
            model.connect_items_changed(glib::clone!(
                #[weak]
                idle,
                #[weak]
                other,
                move |items, _, _, _| {
                    idle.set_visible(items.n_items() == 0 && other.first_child().is_none());
                }
            ));
        }
        // Keep the child models alive for the panel lifetime.
        let external = vertical();
        external.append(&idle);
        list.append(&external);
        external.connect_map(move |_| {
            idle.set_visible(observers.iter().all(|items| items.n_items() == 0));
        });
        Self {
            groups,
            completed,
            idle: external,
        }
    }

    // Reparenting a focused row drops keyboard focus in GTK. Return the
    // control to focus once the destination section is visible.
    pub(super) fn place(&self, widget: &gtk::Box, group: Group) -> Option<gtk::Widget> {
        let rows = &self.groups[group as usize];
        let mut focus = None;
        if let Some(parent) = widget.parent().and_downcast::<gtk::Box>() {
            if &parent == rows {
                return None;
            }
            focus = widget
                .root()
                .and_then(|root| root.focus())
                .filter(|f| f.is_ancestor(widget));
            parent.remove(widget);
        }
        if group == Group::Completed {
            rows.prepend(widget);
            if focus.is_some() && !self.completed.is_expanded() {
                return Some(self.completed.clone().upcast());
            }
        } else {
            rows.append(widget);
        }
        focus
    }

    pub(super) fn refresh(&self, count: usize, successes: usize) {
        self.idle.set_visible(count == 0);
        for key in [Group::Active, Group::Attention, Group::Waiting] {
            let group = &self.groups[key as usize];
            group.set_visible(group.first_child().unwrap().next_sibling().is_some());
        }
        self.completed.set_visible(successes != 0);
        if successes == 0 {
            self.completed.set_expanded(false);
        } else {
            let label = format!("{} ({successes})", tr("Completed"));
            if self.completed.label().as_deref() != Some(&label) {
                self.completed.set_label(Some(&label));
            }
        }
    }

    pub(super) fn clear(&self) {
        for group in &self.groups {
            while let Some(child) = group.last_child().and_downcast::<gtk::Box>() {
                group.remove(&child);
            }
        }
        self.refresh(0, 0);
    }
}
