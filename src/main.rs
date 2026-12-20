use std::env;

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() > 3 || args.len() < 2 {
        println!("Usage: {} [Path-To-File] (Hash-To-Check)", args[0]);
        return;
    }

    match std::fs::File::open(&args[1]) {
        Ok(_) => println!("got file"),
        Err(e) => println!("{e} on {}", args[1]),
    }
}
