//! Whole transfers between two phones in simulated rooms.

use sedov_core::parcel::{Kind, Parcel};
use sedov_core::phy::Channel;
use sedov_core::rng::Rng;
use sedov_core::sim::{Conversation, Noise, Scene};
use sedov_core::station::{Event, Setup};

/// Run until `done`, or for `seconds`. Returns the events with their times.
fn run(talk: &mut Conversation, seconds: f64, mut done: impl FnMut(usize, &Event) -> bool) -> Vec<(f64, usize, Event)> {
    let start = talk.now;
    let mut log = Vec::new();
    while talk.now - start < seconds {
        let mut over = false;
        for (who, events) in talk.step().into_iter().enumerate() {
            for e in events {
                over |= done(who, &e);
                log.push((talk.now - start, who, e));
            }
        }
        if over {
            break;
        }
    }
    log
}

fn bytes(n: usize) -> Vec<u8> {
    let mut rng = Rng::new(n as u64);
    (0..n).map(|_| rng.next_u32() as u8).collect()
}

fn received(log: &[(f64, usize, Event)], who: usize) -> Option<(f64, &Vec<u8>)> {
    log.iter().find_map(|(t, w, e)| match e {
        Event::Received { content, .. } if *w == who => Some((*t, content)),
        _ => None,
    })
}

fn delivered(who: usize, e: &Event) -> bool {
    who == 0 && matches!(e, Event::Delivered { .. })
}

#[test]
fn a_text_arrives_in_the_blink_of_an_eye() {
    let sealed = Parcel::text("Vidimo se u 5 kod kafane. Donesi punjač!").seal();
    let mut talk = Conversation::new(Scene::home(0.5, 1));
    talk.phones[0].send(&sealed, 0.0);
    let log = run(&mut talk, 10.0, delivered);
    let (time, content) = received(&log, 1).expect("nothing arrived");
    assert!(time < 1.2, "{time}");
    let p = Parcel::open(content, content.len()).unwrap().parcel;
    assert_eq!(
        (p.kind, String::from_utf8(p.body).unwrap().as_str()),
        (Kind::Text, "Vidimo se u 5 kod kafane. Donesi punjač!")
    );
    assert!(log.iter().any(|(_, w, e)| delivered(*w, e)));
}

#[test]
fn a_file_arrives_whole_and_shows_up_early() {
    let content = bytes(25_000);
    let mut talk = Conversation::new(Scene::home(0.1, 2));
    let session = talk.phones[0].send(&content, 0.0);
    let mut glimpse = None;
    let start = talk.now;
    while talk.now - start < 40.0 && glimpse.is_none() {
        talk.step();
        glimpse = talk.phones[1].start_of(session).filter(|g| g.len() >= 500);
    }
    assert!(talk.now - start < 1.6);
    assert!(content.starts_with(&glimpse.unwrap()));
    let log = run(&mut talk, 40.0, delivered);
    assert_eq!(received(&log, 1).expect("nothing arrived").1, &content);
}

#[test]
fn phones_that_must_reopen_their_microphone_manage() {
    let content = bytes(12_000);
    let mut talk = Conversation::new(Scene::home(0.2, 3));
    talk.deaf_for = [0.5; 2];
    talk.phones.iter_mut().for_each(|p| p.configure(Setup { deaf_for: 0.5, ..Setup::default() }));
    talk.phones[0].send(&content, 0.0);
    let log = run(&mut talk, 40.0, delivered);
    assert_eq!(received(&log, 1).expect("nothing arrived").1, &content);
    assert!(log.iter().any(|(_, w, e)| delivered(*w, e)));
}

#[test]
fn a_muffled_microphone_only_makes_it_slower() {
    // Some phones cut everything above 8 kHz off.
    let content = bytes(6_000);
    let mut talk = Conversation::new(Scene { lowpass_hz: Some(8000.0), ..Scene::home(0.3, 4) });
    talk.phones[0].send(&content, 0.0);
    let log = run(&mut talk, 40.0, delivered);
    assert_eq!(received(&log, 1).expect("nothing arrived").1, &content);
}

#[test]
fn a_broadcast_needs_no_answer() {
    let content = bytes(3_000);
    let mut talk = Conversation::new(Scene::home(1.5, 5));
    talk.phones[0].configure(Setup { broadcast: true, ..Setup::default() });
    talk.phones[0].send(&content, 0.0);
    let log = run(&mut talk, 30.0, |who, e| who == 1 && matches!(e, Event::Received { .. }));
    assert_eq!(received(&log, 1).expect("nothing arrived").1, &content);
    assert_eq!(talk.talked[1], 0.0, "the listener should have kept quiet");
}

#[test]
fn it_can_whisper_above_most_peoples_hearing() {
    let sealed = Parcel::text("psst").seal();
    let mut talk = Conversation::new(Scene::home(0.15, 6));
    talk.phones[0].configure(Setup { channel: Channel::Silent, ..Setup::default() });
    talk.phones[0].send(&sealed, 0.0);
    let log = run(&mut talk, 25.0, delivered);
    assert_eq!(received(&log, 1).expect("nothing arrived").1, &sealed);
}

#[test]
fn an_interrupted_transfer_goes_on_where_it_stopped() {
    let content = bytes(30_000);
    let mut talk = Conversation::new(Scene::home(0.1, 7));
    talk.phones[0].send(&content, 0.0);
    let have = |e: &Event| match e {
        Event::Receiving(p) => p.have,
        _ => 0,
    };
    run(&mut talk, 20.0, |who, e| who == 1 && have(e) > 60);
    talk.phones[0].cancel();
    talk.hush(0);
    run(&mut talk, 8.0, |_, _| false);
    talk.phones[0].send(&content, talk.now);
    let log = run(&mut talk, 30.0, delivered);
    let first = log.iter().find(|(_, w, e)| *w == 1 && matches!(e, Event::Receiving(_))).unwrap();
    assert!(have(&first.2) > 60, "{first:?}");
    assert_eq!(received(&log, 1).expect("nothing arrived").1, &content);
}

#[test]
fn both_can_speak_up_at_once() {
    let (a, b) = (bytes(300), bytes(301));
    let mut talk = Conversation::new(Scene::home(0.4, 8));
    talk.phones[0].send(&a, 0.0);
    talk.phones[1].send(&b, 0.0);
    let mut open = [true; 2];
    let log = run(&mut talk, 30.0, |who, e| {
        open[who] &= !matches!(e, Event::Delivered { .. });
        open == [false; 2]
    });
    assert_eq!(received(&log, 1).expect("a did not arrive").1, &a);
    assert_eq!(received(&log, 0).expect("b did not arrive").1, &b);
}

#[test]
fn people_talking_do_not_get_in_the_way() {
    let content = bytes(8_000);
    let mut talk = Conversation::new(Scene { noise: Noise::Speech, noise_db: 55.0, ..Scene::home(0.3, 9) });
    talk.phones[0].send(&content, 0.0);
    let log = run(&mut talk, 40.0, delivered);
    assert_eq!(received(&log, 1).expect("nothing arrived").1, &content);
}

#[test]
fn a_busy_phone_that_drops_bits_of_sound_still_gets_it_all() {
    let content = bytes(12_000);
    for seed in 0..4 {
        let mut talk = Conversation::new(Scene::home(0.3, seed));
        talk.stutter = 1.0;
        talk.phones[0].send(&content, 0.0);
        let log = run(&mut talk, 40.0, delivered);
        let (time, got) = received(&log, 1).expect("nothing arrived");
        assert!(*got == content && time < 20.0, "room {seed}: {time}");
    }
}

#[test]
fn nobody_there_is_noticed() {
    let mut talk = Conversation::new(Scene::home(0.3, 10));
    talk.deaf_for[1] = f64::INFINITY;
    talk.make_deaf(1);
    talk.phones[0].send(&bytes(100), 0.0);
    let log = run(&mut talk, 30.0, |_, e| matches!(e, Event::Unanswered { .. }));
    assert!(matches!(log.last().unwrap().2, Event::Unanswered { .. }));
}
