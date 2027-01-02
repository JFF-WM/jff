use std::process::{Command, Stdio};

use jff_wm::app::open_files;
use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};

fn limit_of_an_app() -> u64 {
    let mut command = Command::new("sh");
    command.args(["-c", "ulimit -Sn"]).stdout(Stdio::piped());
    let out = open_files::spawn(&mut command)
        .unwrap()
        .wait_with_output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn jff_gets_all_and_apps_what_it_was_started_with() {
    let max = getrlimit(Resource::Nofile).maximum;
    if max.is_some_and(|max| max <= 1000) {
        return;
    }
    let before = Rlimit {
        current: Some(1000),
        maximum: max,
    };
    setrlimit(Resource::Nofile, before).unwrap();
    open_files::raise();
    assert_eq!(getrlimit(Resource::Nofile).current, max);
    assert_eq!(limit_of_an_app(), 1000);
    assert_eq!(getrlimit(Resource::Nofile).current, max);
}
