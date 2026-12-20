//! Folder history for the Project panel. The empty relative path means Assets.

#[derive(Default)]
pub struct FolderHistory {
    back: Vec<String>,
    forward: Vec<String>,
    pub(super) reveal: bool,
}

pub(super) fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// Breadcrumb targets, including Assets itself. Slices always end on a path component.
pub(super) fn breadcrumbs(path: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::once(("Assets", "")).chain(
        path.match_indices('/')
            .map(|(end, _)| &path[..end])
            .chain(std::iter::once(path))
            .filter(|p| !p.is_empty())
            .map(|p| (p.rsplit('/').next().unwrap_or(p), p)),
    )
}

impl FolderHistory {
    pub(super) fn visit(&mut self, current: &mut String, path: &str) {
        if current != path {
            self.back.push(std::mem::replace(current, path.to_owned()));
            self.forward.clear();
        }
        self.reveal = true;
    }

    pub(super) fn can_step(&self, forward: bool) -> bool {
        !(if forward { &self.forward } else { &self.back }).is_empty()
    }

    pub(super) fn step(&mut self, current: &mut String, forward: bool) -> bool {
        let (from, to) = if forward {
            (&mut self.forward, &mut self.back)
        } else {
            (&mut self.back, &mut self.forward)
        };
        let Some(next) = from.pop() else {
            return false;
        };
        to.push(std::mem::replace(current, next));
        self.reveal = true;
        true
    }

    pub(super) fn remap(&mut self, current: &mut String, map: impl Fn(&str) -> Option<String>) {
        if let Some(new) = map(current) {
            *current = new;
            self.reveal = true;
        }
        for path in self.back.iter_mut().chain(&mut self.forward) {
            if let Some(new) = map(path) {
                *path = new;
            }
        }
        self.remove_repeats(current);
    }

    /// Called after a successful filesystem change/rescan, not on every UI frame.
    pub(super) fn reconcile(
        &mut self,
        current: &mut String,
        exists: impl Fn(&str) -> bool,
    ) -> bool {
        self.back.retain(|path| exists(path));
        self.forward.retain(|path| exists(path));
        let mut changed = false;
        while !current.is_empty() && !exists(current) {
            current.truncate(parent(current).len());
            changed = true;
        }
        self.reveal |= changed;
        self.remove_repeats(current);
        changed
    }

    fn remove_repeats(&mut self, current: &str) {
        for stack in [&mut self.back, &mut self.forward] {
            stack.dedup();
            if stack.last().is_some_and(|p| p == current) {
                stack.pop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_do_not_keep_an_unreachable_future() {
        let (mut nav, mut path) = (FolderHistory::default(), String::new());
        assert!(!nav.can_step(false));
        nav.visit(&mut path, "A");
        nav.visit(&mut path, "B");
        assert!(nav.step(&mut path, false));
        nav.visit(&mut path, "A"); // same place is not a new visit
        assert!(nav.can_step(true));
        nav.visit(&mut path, "C");
        assert!(!nav.can_step(true));
        assert!(nav.step(&mut path, false));
        assert_eq!(path, "A");
        assert!(nav.step(&mut path, false));
        assert_eq!(path, "");
        assert!(nav.step(&mut path, true));
        assert_eq!(path, "A");
    }

    #[test]
    fn breadcrumbs_preserve_whole_unicode_segments_and_exact_targets() {
        assert_eq!(breadcrumbs("").collect::<Vec<_>>(), [("Assets", "")]);
        assert_eq!(
            breadcrumbs("素材/a/素材").collect::<Vec<_>>(),
            [
                ("Assets", ""),
                ("素材", "素材"),
                ("a", "素材/a"),
                ("素材", "素材/a/素材")
            ]
        );
        assert_eq!(parent("素材"), "");
        assert_eq!(parent("素材/a"), "素材");
    }

    #[test]
    fn remaps_both_directions_and_repairs_missing_locations_without_fake_visits() {
        let (mut nav, mut path) = (FolderHistory::default(), String::new());
        for dest in ["a", "a/b", "a/b/c", "other"] {
            nav.visit(&mut path, dest);
        }
        nav.step(&mut path, false);
        nav.remap(&mut path, |path| {
            path.strip_prefix("a").map(|rest| format!("z{rest}"))
        });
        assert_eq!(path, "z/b/c");
        assert!(nav.step(&mut path, false));
        assert_eq!(path, "z/b");
        assert!(nav.step(&mut path, true));
        assert_eq!(path, "z/b/c");
        assert!(nav.reconcile(&mut path, |p| p == "z" || p.is_empty()));
        assert_eq!(path, "z");
        assert!(!nav.can_step(true));
        assert!(nav.step(&mut path, false)); // no duplicated "z" stop
        assert_eq!(path, "");
        assert!(!nav.can_step(false));
    }
}
