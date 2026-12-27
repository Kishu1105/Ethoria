//! Optional benchmark harness. The fixture runs in a separate process so
//! Windows client samples exclude the HTTP server and its socket buffers.
use super::*;
use std::{
    env,
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

fn clock_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
}

#[test]
fn compare_transfers() {
    let rt = engine::transfer_runtime().unwrap();
    if let Ok(port) = env::var("ETHORIA_WARP_TLS_PORT") {
        rt.block_on(async {
            let port = port.parse::<u16>().unwrap();
            let url = Url::parse(&format!("https://127.0.0.1:{port}/fixture")).unwrap();
            let root = std::fs::read(env::var_os("ETHORIA_WARP_TEST_CA").unwrap()).unwrap();
            let mut session = fixture(url);
            session.client = Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(30))
                .add_root_certificate(reqwest::Certificate::from_der(&root).unwrap())
                .build()
                .unwrap();
            let (stats, _) = success(session, SIZE, 2).await;
            assert_eq!(stats.readers, 2);
            println!("HTTPS verified {stats:?}");
        });
        return;
    }
    let Ok(profile) = env::var("ETHORIA_WARP_PROFILE") else {
        rt.block_on(async {
            let server = Server::start(SIZE, "free").await;
            for readers in 0..=1 {
                let (stats, _) = success(fixture(server.url.clone()), SIZE, readers).await;
                assert_eq!(stats.readers, readers);
            }
            assert_eq!(server.counts.peak.load(Ordering::SeqCst), 1);
        });
        return;
    };
    assert!(matches!(profile.as_str(), "per" | "free" | "shared"));
    if env::var_os("ETHORIA_WARP_SERVER").is_some() {
        let server = rt.block_on(Server::start(SIZE, &profile));
        println!("LISTEN {}", server.url);
        io::stdout().flush().unwrap();
        let mut line = String::new();
        io::stdin().read_line(&mut line).unwrap();
        let c = &server.counts;
        println!(
            "PEAK {} {} {}",
            c.peak.load(Ordering::SeqCst),
            c.active.load(Ordering::SeqCst),
            c.data.load(Ordering::SeqCst)
        );
        return;
    }
    let readers: usize = env::var("ETHORIA_WARP_READERS").unwrap().parse().unwrap();
    let mut child = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env("ETHORIA_WARP_SERVER", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map(|r| r.unwrap());
    let url = output
        .find_map(|l| l.split_once("LISTEN ").map(|(_, s)| Url::parse(s).unwrap()))
        .unwrap();
    let dir = sandbox();
    let hash = oracle(SIZE, None);
    let mut stats = Stats::default();
    let session = rt.block_on(async { fixture(url) });
    let begin = clock_ms();
    let time = Instant::now();
    rt.block_on(session.run(dir.path(), readers, hash, &mut stats))
        .unwrap();
    let elapsed = time.elapsed();
    let end = clock_ms();
    writeln!(child.stdin.take().unwrap(), "done").unwrap();
    let counts = output
        .find_map(|l| l.strip_prefix("PEAK ").map(str::to_owned))
        .unwrap();
    assert!(child.wait().unwrap().success());
    let file = dir.path().join(if readers == 0 {
        NAME
    } else {
        "fixture.bin.part"
    });
    assert_eq!(oracle(SIZE, Some(&file)), hash);
    assert_eq!(stats.readers, readers);
    assert_eq!(stats.durable, SIZE);
    assert_eq!(stats.pending, 0);
    dir.close().unwrap();
    println!(
        "TRIAL {begin} {end} {} {} {} {} {counts}",
        elapsed.as_micros(),
        stats.probe.as_micros(),
        stats.verify.as_micros(),
        stats.buffers
    );
}
