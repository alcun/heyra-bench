//! Try a run the way the app does it: job <model> [--again] [--stop-after <clips>] [set ...]

use bench_core::job::{Event, Job};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "worker") {
        args.remove(0);
        return bench_core::main(args);
    }
    let again = args.iter().position(|a| a == "--again").map(|i| args.remove(i)).is_some();
    let stop = args.iter().position(|a| a == "--stop-after").map(|i| {
        args.remove(i);
        args.remove(i).parse::<usize>().unwrap()
    });
    let sets: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let (mut job, events) = Job::run(&args[0], &sets, again).unwrap();
    let mut clips = 0;
    for event in events {
        println!("{event:?}");
        clips += matches!(event, Event::Clip { .. }) as usize;
        if stop == Some(clips) {
            job.stop();
        }
    }
    println!("closed");
}
