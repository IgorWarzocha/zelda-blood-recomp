//! A tail exit from a proved forward token can merge in its native selection.
use super::Node;

pub(super) fn compact(nodes: &mut [Node]) -> bool {
    if !tail_exits(nodes, true) {
        return false;
    }
    land_at_tail(nodes);
    true
}

fn tail_exits(nodes: &[Node], tail: bool) -> bool {
    nodes.iter().enumerate().all(|(index, node)| {
        let at_tail = tail && index + 1 == nodes.len();
        match node {
            // No guest operand is skipped: this branch's taken and untaken
            // edges now both meet at the original token exit.
            Node::Break {
                alternate: false,
                tail: None,
                ..
            } => at_tail,
            Node::Switch { cases, .. } => {
                at_tail && cases.iter().all(|case| tail_exits(&case.body, true))
            }
            Node::Skip { body, .. } => tail_exits(body, at_tail),
            Node::Diamond {
                left, right, jump, ..
            } => {
                // A left exit must not start executing the trailing jump's
                // branch-barrier edge, which is owed only on left fallthrough.
                tail_exits(left, at_tail && jump.is_none()) && tail_exits(right, at_tail)
            }
            Node::Router {
                cases, local_merge, ..
            } => {
                if *local_merge {
                    true
                } else {
                    at_tail && cases.iter().all(|case| tail_exits(&case.body, true))
                }
            }
            // Nested scopes own their own exits. Do not cross them.
            Node::Scope { .. }
            | Node::SinglePass { .. }
            | Node::Instruction(_)
            | Node::Acyclic { .. } => true,
            _ => false,
        }
    })
}

fn land_at_tail(nodes: &mut [Node]) {
    for node in nodes {
        match node {
            Node::Break { index, .. } => *node = Node::TokenEdge(*index),
            Node::Switch {
                cases, merge_here, ..
            } => {
                *merge_here = true;
                for case in cases {
                    land_at_tail(&mut case.body);
                    case.falls = true;
                }
            }
            Node::Router {
                cases,
                local_merge: false,
                ..
            } => {
                for case in cases {
                    land_at_tail(&mut case.body);
                    case.falls = true;
                }
            }
            Node::Skip { body, falls, .. } => {
                land_at_tail(body);
                *falls = true;
            }
            Node::Diamond {
                left,
                left_falls,
                right,
                right_falls,
                ..
            } => {
                land_at_tail(left);
                land_at_tail(right);
                *left_falls = true;
                *right_falls = true;
            }
            _ => {}
        }
    }
}
