//! The ids and pending updates of a virtual touchscreen (`jff_wm::primitives::virtual_touch`).

use jff_wm::primitives::virtual_touch::{ContactError, Contacts, Update};

fn down(id: i32) -> Update {
    Update::Down {
        time: 0,
        id,
        at: (1.0, 2.0),
    }
}

fn up(id: i32) -> Update {
    Update::Up { time: 0, id }
}

#[test]
fn updates_wait_for_the_frame_in_order() {
    let mut contacts = Contacts::default();
    for update in [down(1), down(2), up(1)] {
        contacts.push(update).unwrap();
    }
    assert_eq!(contacts.frame(), [down(1), down(2), up(1)]);
    assert!(contacts.frame().is_empty());
}

#[test]
fn an_id_is_free_again_after_up_in_the_same_frame() {
    let mut contacts = Contacts::default();
    contacts.push(down(1)).unwrap();
    assert_eq!(contacts.push(down(1)), Err(ContactError::AlreadyActive));
    contacts.push(up(1)).unwrap();
    assert_eq!(contacts.push(up(1)), Err(ContactError::NotActive));
    assert_eq!(contacts.push(down(1)), Ok(()));
}

#[test]
fn shape_and_orientation_are_checked() {
    let mut contacts = Contacts::default();
    let shape = |major, minor| Update::Shape {
        id: 1,
        major,
        minor,
    };
    let turn = |degrees| Update::Orientation { id: 1, degrees };
    assert_eq!(contacts.push(shape(2.0, 1.0)), Err(ContactError::NotActive));
    assert_eq!(contacts.push(turn(0.0)), Err(ContactError::NotActive));
    contacts.push(down(1)).unwrap();
    assert_eq!(contacts.push(shape(2.0, 2.0)), Ok(()));
    assert_eq!(contacts.push(shape(1.0, 2.0)), Err(ContactError::Shape));
    assert_eq!(contacts.push(shape(1.0, 0.0)), Err(ContactError::Shape));
    assert_eq!(contacts.push(turn(-180.0)), Ok(()));
    assert_eq!(contacts.push(turn(180.5)), Err(ContactError::Orientation));
}

#[test]
fn cancel_drops_pending_updates_and_frees_ids() {
    let mut contacts = Contacts::default();
    contacts.push(down(1)).unwrap();
    contacts.cancel();
    assert!(contacts.frame().is_empty());
    assert_eq!(contacts.push(up(1)), Err(ContactError::NotActive));
    assert_eq!(contacts.push(down(1)), Ok(()));
}
