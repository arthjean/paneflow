#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifetime {
    pub pid: u32,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
}

impl Lifetime {
    pub const fn running(pid: u32, started_at: Option<u64>) -> Self {
        Self {
            pid,
            started_at,
            ended_at: None,
        }
    }

    pub fn saw_the_start_of(&self, started_at: Option<u64>) -> bool {
        let (Some(first), Some(started_at)) = (self.started_at, started_at) else {
            return false;
        };
        first <= started_at && self.ended_at.is_none_or(|last| started_at <= last)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentLink {
    pub pid: u32,
    pub parent_pid: u32,
    pub started_at: Option<u64>,
}

impl ParentLink {
    pub fn is_child_of(&self, parent: Lifetime) -> bool {
        self.parent_pid != 0
            && self.parent_pid == parent.pid
            && self.pid != parent.pid
            && parent.saw_the_start_of(self.started_at)
    }
}

#[cfg(windows)]
impl crate::WindowsProcessEntry {
    pub fn is_child_of(&self, parent: Lifetime) -> bool {
        ParentLink {
            pid: self.pid,
            parent_pid: self.parent_pid,
            started_at: self.started_at,
        }
        .is_child_of(parent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(started_at: Option<u64>) -> ParentLink {
        ParentLink {
            pid: 20,
            parent_pid: 10,
            started_at,
        }
    }

    #[test]
    fn a_child_starts_with_its_parent_or_after_it() {
        let parent = Lifetime::running(10, Some(100));
        assert!(child(Some(150)).is_child_of(parent));
        assert!(
            child(Some(100)).is_child_of(parent),
            "a clock tick can hold both starts"
        );
        assert!(!child(Some(99)).is_child_of(parent));
    }

    #[test]
    fn an_unknown_start_on_either_side_never_makes_a_child() {
        assert!(!child(None).is_child_of(Lifetime::running(10, Some(100))));
        assert!(!child(Some(150)).is_child_of(Lifetime::running(10, None)));
        assert!(!child(None).is_child_of(Lifetime::running(10, None)));
    }

    #[test]
    fn a_program_started_after_the_parent_ended_belongs_to_the_next_owner_of_its_pid() {
        let parent = Lifetime {
            ended_at: Some(200),
            ..Lifetime::running(10, Some(100))
        };
        assert!(child(Some(200)).is_child_of(parent));
        assert!(!child(Some(201)).is_child_of(parent));
        assert!(!child(None).is_child_of(parent));
    }

    #[test]
    fn another_parent_the_process_itself_and_pid_zero_never_make_a_child() {
        assert!(!child(Some(150)).is_child_of(Lifetime::running(11, Some(100))));
        let own_parent = ParentLink {
            pid: 10,
            ..child(Some(150))
        };
        assert!(!own_parent.is_child_of(Lifetime::running(10, Some(100))));
        let orphan = ParentLink {
            parent_pid: 0,
            ..child(Some(150))
        };
        assert!(!orphan.is_child_of(Lifetime::running(0, Some(100))));
    }
}
