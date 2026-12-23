//! Stack use of functions that call each other in a circle, if a limit is
//! known for how many calls of some of them can be open at once.
//!
//! Between two calls of functions with a limit, the way through the circle
//! cannot repeat anything. So the sum over those functions of their limit times
//! the longest such way is never exceeded.

use crate::calls::Branch;
use crate::graph::components;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A function of the circle.
pub struct Member<'a> {
    pub frame: u64,
    pub branches: &'a [Branch],
    /// Calls itself. That is not in `branches`.
    pub itself: bool,
}

#[derive(Debug, Default)]
pub struct Circle {
    /// Bytes that the circle needs if it is entered at a function.
    pub own: HashMap<u32, u64>,
    /// Functions outside that are called, and bytes that are free again then.
    pub exits: Vec<(u32, u64)>,
    /// How often each function is counted, whichever is entered.
    pub times: BTreeMap<u32, u64>,
    /// The next function on the way to the first one with a limit.
    next: HashMap<u32, Option<u32>>,
    group: HashMap<u32, u32>,
    largest: HashMap<u32, u32>,
}

impl Circle {
    /// Everything that `own` counts for `start`, with how often.
    pub fn path(&self, start: u32) -> Vec<(u32, u64)> {
        let mut path = Vec::new();
        let mut times = self.times.clone();
        let mut at = self.group.get(&start).copied();
        while let Some(group) = at {
            let largest = self.largest[&group];
            path.push((largest, times.remove(&largest).unwrap_or(0) + 1));
            at = self.next.get(&group).copied().flatten();
        }
        path.extend(times.remove(&start).map(|limit| (start, limit)));
        path.extend(times);
        path
    }
}

/// `Err` has functions that still call themselves without a limit.
pub fn count(
    members: &BTreeMap<u32, Member<'_>>,
    limits: &BTreeMap<u32, u64>,
) -> Result<Circle, BTreeSet<u32>> {
    let is_free = |at: &u32| members.contains_key(at) && !limits.contains_key(at);
    let targets = |at: u32| {
        let branches = members[&at].branches.iter();
        branches.map(|(Branch::Call(to) | Branch::Jump(to))| *to)
    };
    let free: Vec<u32> = members.keys().copied().filter(is_free).collect();
    // What still jumps in a circle, without a call, uses the same stack.
    let group = components(&free, |at| targets(at).filter(is_free).collect::<Vec<_>>());
    let grows = |at: &&u32| {
        let calls = members[*at].branches.iter().any(|branch| match branch {
            Branch::Call(to) => is_free(to) && group[to] == group[*at],
            Branch::Jump(_) => false,
        });
        calls || members[*at].itself
    };
    let open: BTreeSet<u32> = free.iter().filter(grows).copied().collect();
    if !open.is_empty() {
        return Err(open);
    }

    let mut largest: HashMap<u32, u32> = HashMap::new();
    let mut below: HashMap<u32, BTreeSet<u32>> = HashMap::new();
    for at in &free {
        let one = largest.entry(group[at]).or_insert(*at);
        if members[at].frame > members[one].frame {
            *one = *at;
        }
        let others = targets(*at).filter(is_free).map(|to| group[&to]);
        let others = others.filter(|to| *to != group[at]);
        below.entry(group[at]).or_default().extend(others);
    }
    // The longest way from each group on, without functions that have a limit
    let mut length: HashMap<u32, u64> = HashMap::new();
    let mut next: HashMap<u32, Option<u32>> = HashMap::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut stack: Vec<u32> = largest.keys().copied().collect();
    while let Some(at) = stack.last().copied() {
        if length.contains_key(&at) {
            stack.pop();
        } else if seen.insert(at) {
            stack.extend(below[&at].iter().filter(|to| !seen.contains(to)));
        } else {
            stack.pop();
            let longest = below[&at].iter().max_by_key(|to| length[to]).copied();
            let rest = longest.map_or(0, |to| length[&to]);
            length.insert(at, members[&largest[&at]].frame.saturating_add(rest));
            next.insert(at, longest);
        }
    }

    let mut all = 0u64;
    let mut times: BTreeMap<u32, u64> = BTreeMap::new();
    for (at, limit) in limits.iter().filter(|(at, _)| members.contains_key(at)) {
        let starts = targets(*at).filter(is_free).map(|to| group[&to]);
        let longest = starts.max_by_key(|to| length[to]);
        let round = longest.map_or(0, |to| length[&to]);
        let round = round.saturating_add(members[at].frame);
        all = all.saturating_add(round.saturating_mul(*limit));
        times.insert(*at, *limit);
        let mut on = longest;
        while let Some(group) = on {
            let one = times.entry(largest[&group]).or_default();
            *one = one.saturating_add(*limit);
            on = next[&group];
        }
    }
    let own = |at: &u32| {
        let first = group.get(at).map_or(0, |group| length[group]);
        (*at, all.saturating_add(first))
    };
    let mut exits: BTreeMap<u32, u64> = BTreeMap::new();
    for member in members.values() {
        for branch in member.branches {
            let (to, free) = match branch {
                Branch::Call(to) => (to, 0),
                Branch::Jump(to) => (to, member.frame),
            };
            if !members.contains_key(to) {
                let least = exits.entry(*to).or_insert(free);
                *least = free.min(*least);
            }
        }
    }
    Ok(Circle {
        own: members.keys().map(own).collect(),
        exits: exits.into_iter().collect(),
        times,
        next,
        group,
        largest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The most that any run needs, from trying them all. A way out of the
    /// circle leads to a function that needs `below`.
    struct Search<'a> {
        members: &'a BTreeMap<u32, Member<'a>>,
        left: BTreeMap<u32, u64>,
        below: &'a [u64],
        /// Not finished yet. Jumps can come back without using more.
        open: HashSet<(u32, u64, Vec<u64>)>,
        steps: usize,
    }

    impl Search<'_> {
        fn most(&mut self, at: u32, used: u64) -> u64 {
            self.steps += 1;
            assert!(self.steps < 5_000_000, "the example is too large");
            let state = (at, used, self.left.values().copied().collect());
            if !self.open.insert(state.clone()) {
                return 0;
            }
            if let Some(left) = self.left.get_mut(&at) {
                if *left == 0 {
                    self.open.remove(&state);
                    return 0;
                }
                *left -= 1;
            }
            let member = &self.members[&at];
            let full = used + member.frame;
            let mut most = full;
            if member.itself {
                most = most.max(self.most(at, full));
            }
            for branch in member.branches {
                let (to, used) = match branch {
                    Branch::Call(to) => (*to, full),
                    Branch::Jump(to) => (*to, used),
                };
                most = most.max(match to.checked_sub(100) {
                    Some(outside) => used + self.below[outside as usize],
                    None => self.most(to, used),
                });
            }
            if let Some(left) = self.left.get_mut(&at) {
                *left += 1;
            }
            self.open.remove(&state);
            most
        }
    }

    #[test]
    fn no_run_needs_more_than_was_counted() {
        let mut seed = 1u32;
        let mut random = |below: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % below
        };
        let (mut counted, mut exact) = (0, 0);
        let (mut sum_said, mut sum_needs) = (0, 0);
        for _ in 0..4000 {
            let size = 1 + random(4);
            let below: Vec<u64> = (0..2).map(|_| random(200).into()).collect();
            let mut branches: Vec<Vec<Branch>> = Vec::new();
            for from in 0..size {
                let mut own = Vec::new();
                for _ in 0..random(4) {
                    match random(7) {
                        4 => own.push(Branch::Call(100 + random(2))),
                        5 => own.push(Branch::Jump(100 + random(2))),
                        6 => own.push(Branch::Jump(random(size))),
                        _ => own.push(Branch::Call(random(size))),
                    }
                }
                own.retain(|b| ![Branch::Call(from), Branch::Jump(from)].contains(b));
                branches.push(own);
            }
            let all: Vec<u32> = (0..size).collect();
            let group = components(&all, |at| {
                let own = branches[at as usize].iter();
                let own = own.map(|(Branch::Call(to) | Branch::Jump(to))| *to);
                own.filter(|to| *to < size).collect::<Vec<_>>()
            });
            if all.iter().any(|at| group[at] != group[&0]) {
                continue;
            }
            let members: BTreeMap<u32, Member<'_>> = (0..size)
                .map(|at| {
                    let member = Member {
                        frame: (8 * random(12)).into(),
                        branches: &branches[at as usize],
                        itself: random(4) == 0,
                    };
                    (at, member)
                })
                .collect();
            let limits: BTreeMap<u32, u64> = (0..size)
                .filter(|_| random(2) == 0)
                .map(|at| (at, 1u64))
                .collect();
            let mut limits = limits;
            for limit in limits.values_mut() {
                *limit += u64::from(random(3));
            }
            let Ok(circle) = count(&members, &limits) else {
                continue;
            };
            for start in 0..size {
                let mut search = Search {
                    members: &members,
                    left: limits.clone(),
                    below: &below,
                    open: HashSet::new(),
                    steps: 0,
                };
                let needs = search.most(start, 0);
                let own = circle.own[&start];
                let outside = circle.exits.iter();
                let outside =
                    outside.map(|(to, free)| own.saturating_sub(*free) + below[*to as usize - 100]);
                let said = outside.max().unwrap_or(0).max(own);
                assert!(said >= needs, "{said} for {needs}");
                counted += 1;
                exact += usize::from(said == needs);
                sum_said += said;
                sum_needs += needs;
                if size == 1 && members[&0].itself {
                    assert_eq!(said, needs);
                }
                // The path explains every byte.
                let path = circle.path(start);
                let sum: u64 = path.iter().map(|(at, n)| members[at].frame * n).sum();
                assert_eq!(sum, own);
            }
        }
        // Sure, but not useless: exact in most cases, and never far off.
        assert!(
            counted > 1000 && exact * 2 > counted,
            "{exact} of {counted}"
        );
        assert!(sum_said * 3 < sum_needs * 4, "{sum_said} for {sum_needs}");
    }

    #[test]
    fn a_circle_without_a_limit_is_not_counted() {
        let (to_1, to_0) = ([Branch::Call(1)], [Branch::Call(0)]);
        let member = |branches, itself| Member {
            frame: 8,
            branches,
            itself,
        };
        let two = BTreeMap::from([(0, member(&to_1[..], false)), (1, member(&to_0[..], true))]);
        let one = count(&two, &BTreeMap::from([(0, 5)]));
        assert_eq!(one.unwrap_err(), BTreeSet::from([1]));
        assert!(count(&two, &BTreeMap::from([(1, 5)])).is_ok());
        assert!(count(&two, &BTreeMap::new()).is_err());
    }
}
