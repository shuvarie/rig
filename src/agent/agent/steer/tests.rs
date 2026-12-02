//! The queue itself: order, sharing, and what a take leaves behind.

use super::*;

fn text(message: &Message) -> String {
    match message {
        Message::User { content } => content
            .iter()
            .filter_map(|item| match item {
                crate::message::UserContent::Text(text) => Some(text.text.clone()),
                _ => None,
            })
            .collect(),
        _ => String::new(),
    }
}

#[test]
fn messages_land_in_the_order_they_were_queued() {
    let steer = SteerHandle::new();
    steer.steer("first");
    steer.steer("second");

    assert_eq!(steer.queued(), 2);
    let taken = steer.take();
    let texts: Vec<String> = taken.iter().map(text).collect();
    assert_eq!(texts, ["first", "second"]);
}

#[test]
fn a_take_leaves_the_queue_empty() {
    let steer = SteerHandle::new();
    steer.steer("only");
    assert_eq!(steer.take().len(), 1);
    assert!(steer.is_empty(), "the messages left the handle");
    assert!(steer.take().is_empty());
}

#[test]
fn clones_share_one_queue() {
    let steer = SteerHandle::new();
    let held = steer.clone();
    held.steer("queued through the clone");

    assert_eq!(steer.queued(), 1, "the handle sees what its clone queued");
    assert_eq!(text(&steer.take()[0]), "queued through the clone");
    assert!(held.is_empty(), "and the clone sees the take");
}

#[test]
fn an_empty_handle_is_empty() {
    let steer = SteerHandle::new();
    assert!(steer.is_empty());
    assert_eq!(steer.queued(), 0);
    assert!(steer.take().is_empty());
}
