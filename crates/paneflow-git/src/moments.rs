#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Moment {
    BeforeGit,
    AfterARefusedDeletion,
    BeforeTheFolderMoves,
    BetweenDeletions,
    BeforeTheGitDirectoryGoes,
    BeforeTheFilesGo,
    BeforeAWorktreeIsRegistered,
}

type AnotherProgram = Box<dyn Fn(Moment)>;

thread_local! {
    static ANOTHER_PROGRAM: std::cell::RefCell<Option<AnotherProgram>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn while_another_program<T>(
    acts: impl Fn(Moment) + 'static,
    run: impl FnOnce() -> T,
) -> T {
    ANOTHER_PROGRAM.set(Some(Box::new(acts)));
    let outcome = run();
    ANOTHER_PROGRAM.set(None);
    outcome
}

pub(crate) fn reach(moment: Moment) {
    ANOTHER_PROGRAM.with_borrow(|program| {
        if let Some(act) = program {
            act(moment);
        }
    });
}
