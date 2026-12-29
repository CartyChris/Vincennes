//! Runs the stand-in on its own, for trying the app by hand.

fn main() -> std::io::Result<()> {
    let delay = std::time::Duration::from_millis(20);
    let mock = vincennes_mock::start(vincennes_mock::Options { chunk_delay: delay, ..Default::default() })?;
    println!("{}", mock.base_url);
    loop {
        std::thread::park();
    }
}
