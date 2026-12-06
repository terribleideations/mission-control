//! Allowed state changes (TDD Appendix A). The one place that says who may move an item where.

use crate::model::{Actor, Kind, State};

/// Whether `actor` may move an item whose stored state is `stored` to `to`, judged on the
/// state it is in now: a deferral that is due has already returned to `open` (Appendix A, "the
/// time passes"), even if no write has stored that yet. Either reading allows the move, so a
/// Put back or reopen of a due deferral still applies, and so does anything open allows.
pub fn allowed_now(kind: Kind, stored: State, due: bool, to: State, by: Actor) -> bool {
    allowed_for(kind, stored, to, by) || (due && allowed_for(kind, State::Open, to, by))
}

/// Whether `actor` may move an item from `from` to `to`, by the Appendix A table.
///
/// | From | To | By |
/// |---|---|---|
/// | open | doing | user: Start |
/// | doing, deferred | open | user: Put back |
/// | open, doing | done | user: Done; the agent: close |
/// | open, doing | deferred | user: Later |
/// | deferred | open | the time passes; the agent: reopen |
/// | open, doing | dropped | user: Not mine |
/// | open, doing | decided | user: Decide or a quick answer; the agent: `mc item decide`. Questions only. |
/// | decided | done | the agent: close, with a receipt |
/// | deferred | done | the agent: close, with a receipt (finished before the deferral ends) |
/// | open, doing, deferred, decided | withdrawn | the agent: close |
/// | done, dropped, withdrawn, decided | open | user: Reopen; the agent: reopen, with the reason |
///
/// Slice 5 (tracked work) adds:
///
/// | From | To | By |
/// |---|---|---|
/// | open, doing, deferred | waiting | the agent: wait |
/// | waiting | open | the agent: promote, at a rank, with the reason; user: Bring to queue, to the top |
/// | decided | open | the agent: promote, at a rank, with a new ask (the reopen row above) |
/// | decided | waiting | the agent: wait. The decision stays on the item. |
/// | waiting | done | user: Done; the agent: close, with a receipt |
/// | waiting | dropped | user: Not mine |
/// | waiting | withdrawn | the agent: close |
///
/// "Questions only" depends on the item's kind; [`allowed_for`] adds that rule. Two of the
/// user's actions end in open: Put back (from doing or deferred), Reopen (from a closed
/// state) and Bring to queue (from waiting); [`crate::actions`] keeps each to its own rows.
pub fn allowed(from: State, to: State, by: Actor) -> bool {
    use Actor::{Agent, Time, User};
    use State::*;
    matches!(
        (from, to, by),
        (Open, Doing, User)
            | (Doing | Deferred, Open, User)
            | (Open | Doing, Done, User | Agent)
            | (Open | Doing, Deferred, User)
            | (Deferred, Open, Time | Agent)
            | (Open | Doing, Dropped, User)
            | (Open | Doing, Decided, User | Agent)
            | (Decided | Deferred, Done, Agent)
            | (Open | Doing | Deferred | Decided, Withdrawn, Agent)
            | (Done | Dropped | Withdrawn | Decided, Open, User | Agent)
            | (Open | Doing | Deferred | Decided, Waiting, Agent)
            | (Waiting, Open, User | Agent)
            | (Waiting, Done, User | Agent)
            | (Waiting, Dropped, User)
            | (Waiting, Withdrawn, Agent)
    )
}

/// [`allowed`], plus: only a question can be decided.
pub fn allowed_for(kind: Kind, from: State, to: State, by: Actor) -> bool {
    if to == State::Decided && kind != Kind::Question {
        return false;
    }
    allowed(from, to, by)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Actor, Kind, State};
    use std::collections::HashSet;

    /// The Appendix A table, written out as every allowed (from, to, by) triple.
    fn expected() -> HashSet<(State, State, Actor)> {
        use Actor::*;
        use State::*;
        let rows: &[(&[State], State, &[Actor])] = &[
            (&[Open], Doing, &[User]),
            (&[Doing, Deferred], Open, &[User]),
            (&[Open, Doing], Done, &[User, Agent]),
            (&[Open, Doing], Deferred, &[User]),
            (&[Deferred], Open, &[Time, Agent]),
            (&[Open, Doing], Dropped, &[User]),
            (&[Open, Doing], Decided, &[User, Agent]),
            (&[Decided, Deferred], Done, &[Agent]),
            (&[Open, Doing, Deferred, Decided], Withdrawn, &[Agent]),
            (&[Done, Dropped, Withdrawn, Decided], Open, &[User, Agent]),
            // Slice 5.
            (&[Open, Doing, Deferred, Decided], Waiting, &[Agent]),
            (&[Waiting], Open, &[User, Agent]),
            (&[Waiting], Done, &[User, Agent]),
            (&[Waiting], Dropped, &[User]),
            (&[Waiting], Withdrawn, &[Agent]),
        ];
        let mut set = HashSet::new();
        for (froms, to, bys) in rows {
            for f in *froms {
                for b in *bys {
                    set.insert((*f, *to, *b));
                }
            }
        }
        set
    }

    #[test]
    fn every_triple_matches_appendix_a() {
        let want = expected();
        let mut checked = 0;
        for &from in State::ALL {
            for &to in State::ALL {
                for &by in Actor::ALL {
                    assert_eq!(
                        allowed(from, to, by),
                        want.contains(&(from, to, by)),
                        "{from} -> {to} by {by}"
                    );
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 8 * 8 * 3);
        assert_eq!(want.len(), 31 + 4 + 2 + 2 + 1 + 1);
    }

    #[test]
    fn no_self_transitions_and_time_only_releases_deferrals() {
        for &s in State::ALL {
            for &by in Actor::ALL {
                assert!(!allowed(s, s, by));
            }
        }
        for &from in State::ALL {
            for &to in State::ALL {
                if allowed(from, to, Actor::Time) {
                    assert_eq!((from, to), (State::Deferred, State::Open));
                }
            }
        }
    }

    #[test]
    fn only_questions_are_decided() {
        for &kind in Kind::ALL {
            for &from in State::ALL {
                for &to in State::ALL {
                    for &by in Actor::ALL {
                        let want = allowed(from, to, by)
                            && (to != State::Decided || kind == Kind::Question);
                        assert_eq!(
                            allowed_for(kind, from, to, by),
                            want,
                            "{kind} {from}->{to} {by}"
                        );
                    }
                }
            }
        }
        assert!(allowed_for(
            Kind::Question,
            State::Open,
            State::Decided,
            Actor::User
        ));
        assert!(!allowed_for(
            Kind::Review,
            State::Open,
            State::Decided,
            Actor::User
        ));
    }
}
