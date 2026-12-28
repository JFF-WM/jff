//! `run-on-seat` and `seat`: what they are asked for.

use jff_wm::input::player_seat::SeatOp;
use jff_wm::ipc::{parse_request, Request};

fn seat(line: &str) -> SeatOp {
    match parse_request(line) {
        Ok(Request::Seat(name, op)) if name == "player1" => op,
        other => panic!("{line:?} is {other:?}"),
    }
}

#[test]
fn the_actions_of_a_seat_are_parsed() {
    assert_eq!(seat("seat player1"), SeatOp::Get);
    assert_eq!(seat("seat player1 move 10 -20"), SeatOp::Move(10, -20));
    assert_eq!(seat("seat player1 move-rel -3 0"), SeatOp::MoveRel(-3, 0));
    assert!(matches!(
        seat("seat player1 click left"),
        SeatOp::Click(0x110)
    ));
    assert_eq!(
        seat("seat player1 type-key ctrl+c"),
        SeatOp::TypeKey("ctrl+c".into())
    );
    assert_eq!(
        seat("seat player1 cursor-image 7"),
        SeatOp::CursorImage(Some(7))
    );
    for wrong in [
        "seat player1 cursor-image x",
        "seat",
        "seat player0",
        "seat player9",
        "seat player01",
        "seat jff",
        "seat player1 move 1",
        "seat player1 move a b",
        "seat player1 click side",
        "seat player1 scroll up 0",
        "seat player1 dance",
    ] {
        assert!(parse_request(wrong).is_err(), "{wrong:?} was taken");
    }
}

#[test]
fn a_program_is_put_on_a_seat() {
    let run = |line: &str| parse_request(line).unwrap();
    let game = Request::RunOnSeat("player1".into(), vec!["game".into(), "-x".into()]);
    assert_eq!(run("run-on-seat player1 game -x"), game);
    assert_eq!(run("run-on-seat player1 -- game -x"), game);
    assert!(parse_request("run-on-seat player1").is_err());
    assert!(parse_request("run-on-seat game").is_err());

    let nested = run("run-on-seat player2 nested-x 1280x720 fsr1 -- game");
    assert_eq!(
        nested,
        run("nested-x 1280x720 fsr1 seat=player2 -- game"),
        "the two spellings differ"
    );
    let Request::NestedX(spec) = nested else {
        panic!("not nested-x: {nested:?}");
    };
    assert_eq!(spec.seat.as_deref(), Some("player2"));
    assert_eq!(spec.argv, ["game"]);
    assert!(parse_request("nested-x 1280x720 seat=me -- game").is_err());
}
