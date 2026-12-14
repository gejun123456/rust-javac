//! Opt-in, authenticated loopback worker. The javac-compatible client still
//! parses options/argfiles in its own directory before sending a compile request.
use super::*;
use rusty_javac::CompilerSession;
use std::io::{self, Cursor, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

const PROTOCOL: &str = "rust-javac-worker-v1";
const MAX_FRAME: usize = 16 * 1024 * 1024;
const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_REQUESTS: usize = 256;
const MAX_PARKED: usize = 16;
const PING: u32 = 2;

fn failure(message: impl ToString) -> String {
    format!("rust-javac worker: {}", message.to_string())
}
fn put_int(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(&n.to_be_bytes());
}
fn put_string(out: &mut Vec<u8>, s: &str) {
    put_int(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}
fn put_strings(out: &mut Vec<u8>, strings: &[String]) {
    put_int(out, strings.len() as u32);
    for s in strings {
        put_string(out, s);
    }
}
fn integer(input: &mut Cursor<&[u8]>) -> Result<u32, String> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes).map_err(failure)?;
    Ok(u32::from_be_bytes(bytes))
}
fn string(input: &mut Cursor<&[u8]>) -> Result<String, String> {
    let len = integer(input)? as usize;
    let start = input.position() as usize;
    let bytes = input
        .get_ref()
        .get(
            start
                ..start
                    .checked_add(len)
                    .ok_or_else(|| failure("invalid string length"))?,
        )
        .ok_or_else(|| failure("truncated string"))?;
    let value = std::str::from_utf8(bytes).map_err(failure)?.to_owned();
    input.set_position((start + len) as u64);
    Ok(value)
}
fn strings(input: &mut Cursor<&[u8]>) -> Result<Vec<String>, String> {
    let count = integer(input)? as usize;
    if count > MAX_FRAME / 4 {
        return Err(failure("too many arguments"));
    }
    (0..count).map(|_| string(input)).collect()
}
fn boolean(input: &mut Cursor<&[u8]>) -> Result<bool, String> {
    match integer(input)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(failure("invalid boolean")),
    }
}
fn finish(input: &Cursor<&[u8]>) -> Result<(), String> {
    if input.position() as usize == input.get_ref().len() {
        Ok(())
    } else {
        Err(failure("trailing request data"))
    }
}
fn read_frame(stream: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut size = [0; 4];
    stream.read_exact(&mut size).map_err(failure)?;
    let size = u32::from_be_bytes(size) as usize;
    if size > MAX_FRAME {
        return Err(failure("request exceeds 16 MiB"));
    }
    let mut bytes = vec![0; size];
    stream.read_exact(&mut bytes).map_err(failure)?;
    Ok(bytes)
}
fn write_frame(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_FRAME {
        return Err(failure("message exceeds 16 MiB"));
    }
    stream
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .map_err(failure)?;
    stream.write_all(bytes).map_err(failure)
}
fn home() -> Result<String, String> {
    let path = env::var_os("JAVA_HOME").ok_or_else(|| failure("JAVA_HOME is required"))?;
    fs::canonicalize(path)
        .map_err(failure)?
        .into_os_string()
        .into_string()
        .map_err(|_| failure("JAVA_HOME must be UTF-8"))
}
fn cwd() -> Result<String, String> {
    env::current_dir()
        .map_err(failure)?
        .into_os_string()
        .into_string()
        .map_err(|_| failure("working directory must be UTF-8"))
}

fn token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(
                handle: *mut std::ffi::c_void,
                buffer: *mut u8,
                len: u32,
                flags: u32,
            ) -> i32;
        }
        // BCRYPT_USE_SYSTEM_PREFERRED_RNG; no algorithm handle is required.
        if unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                2,
            )
        } != 0
        {
            return Err(io::Error::other("system random generator failed"));
        }
    }
    #[cfg(not(windows))]
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub(super) fn client(config: Option<CompilerConfig>) -> Result<(i32, Vec<String>), String> {
    let endpoint = env::var("RUST_JAVAC_WORKER")
        .map_err(|_| failure("set RUST_JAVAC_WORKER to the endpoint printed by --worker"))?;
    let (address, secret) = endpoint
        .split_once('/')
        .ok_or_else(|| failure("invalid RUST_JAVAC_WORKER endpoint"))?;
    let address: SocketAddr = address.parse().map_err(failure)?;
    if address.ip() != Ipv4Addr::LOCALHOST || secret.len() != 64 {
        return Err(failure("worker endpoint must be 127.0.0.1:<port>/<token>"));
    }
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(failure)?;
    stream.set_nodelay(true).map_err(failure)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(600)))
        .map_err(failure)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(failure)?;
    let mut request = Vec::new();
    put_string(&mut request, PROTOCOL);
    put_string(&mut request, secret);
    put_int(&mut request, u32::from(config.is_some()));
    if let Some(c) = config {
        put_string(&mut request, &home()?);
        put_string(&mut request, &cwd()?);
        put_int(&mut request, c.java_version);
        put_int(&mut request, c.use_host_platform.into());
        put_string(&mut request, &c.output_dir);
        put_strings(&mut request, &c.classpath);
        put_strings(&mut request, &c.source_files);
        put_strings(&mut request, &c.source_packages);
        put_int(&mut request, c.incremental.into());
        put_int(&mut request, c.debug_locals.into());
        put_int(&mut request, c.emit_parameter_names.into());
    }
    write_frame(&mut stream, &request)?;
    let response = read_frame(&mut stream)?;
    let mut input = Cursor::new(response.as_slice());
    let code = integer(&mut input)? as i32;
    let errors = strings(&mut input)?;
    finish(&input)?;
    if !(0..=2).contains(&code) {
        return Err(failure("invalid worker exit code"));
    }
    Ok((code, errors))
}

// A liveness probe has no compile result and does not consume a request or
// extend the session lifetime.
fn handle(
    bytes: &[u8],
    secret: &str,
    java_home: &str,
    launch_dir: &Path,
    session: &mut CompilerSession,
) -> Result<Option<(bool, i32, Vec<String>)>, String> {
    let mut input = Cursor::new(bytes);
    if string(&mut input)? != PROTOCOL {
        return Err(failure(
            "protocol mismatch; restart worker with this compiler",
        ));
    }
    let supplied = string(&mut input)?;
    if supplied.len() != secret.len()
        || supplied
            .bytes()
            .zip(secret.bytes())
            .fold(0, |a, (b, c)| a | (b ^ c))
            != 0
    {
        return Err(failure("authentication failed"));
    }
    match integer(&mut input)? {
        0 => {
            finish(&input)?;
            return Ok(Some((true, 0, Vec::new())));
        }
        1 => {}
        PING => {
            finish(&input)?;
            return Ok(None);
        }
        _ => return Err(failure("invalid operation")),
    }
    if string(&mut input)? != java_home {
        return Err(failure(
            "JAVA_HOME differs from worker; start a separate worker for this JDK",
        ));
    }
    let directory = string(&mut input)?;
    let config = CompilerConfig {
        java_version: integer(&mut input)?,
        use_host_platform: boolean(&mut input)?,
        output_dir: string(&mut input)?,
        classpath: strings(&mut input)?,
        source_files: strings(&mut input)?,
        source_packages: strings(&mut input)?,
        incremental: boolean(&mut input)?,
        debug_locals: boolean(&mut input)?,
        emit_parameter_names: boolean(&mut input)?,
    };
    finish(&input)?;
    if !(8..=21).contains(&config.java_version) || config.source_files.is_empty() {
        return Err(failure("invalid compilation configuration"));
    }
    // The server handles one request at a time; compile() joins all its worker
    // threads before returning, so no other compile can observe a cwd change.
    let switch_dir = Path::new(&directory) != launch_dir;
    if switch_dir {
        env::set_current_dir(&directory).map_err(failure)?;
    }
    let result = session.compile(config);
    // Windows keeps the cwd locked. Release it before replying, even on errors.
    if switch_dir && let Err(error) = env::set_current_dir(launch_dir) {
        return Ok(Some((
            true,
            2,
            vec![failure(format!("cannot restore worker directory: {error}"))],
        )));
    }
    match result {
        Ok(()) => Ok(Some((false, 0, Vec::new()))),
        Err(errors) => Ok(Some((false, 1, errors))),
    }
}

pub(super) fn server() -> Result<(), String> {
    ensure_java_home()?;
    let java_home = home()?;
    let launch_dir = env::current_dir().map_err(failure)?;
    // Pin relative JAVA_HOME before switching to client directories.
    // SAFETY: only the main thread exists until the listener starts below.
    unsafe { env::set_var("JAVA_HOME", &java_home) };
    let secret = token().map_err(failure)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(failure)?;
    println!(
        "RUST_JAVAC_WORKER={}/{}",
        listener.local_addr().map_err(failure)?,
        secret
    );
    io::stdout().flush().map_err(failure)?;
    let (sender, receiver) = std::sync::mpsc::sync_channel(0);
    let incoming = sender.clone();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            if incoming.send(connection).is_err() {
                break;
            }
        }
    });
    let mut session = CompilerSession::new();
    let parked = std::sync::Arc::new(());
    let mut last_request = Instant::now();
    let mut requests = 0;
    loop {
        let mut stream =
            match receiver.recv_timeout(IDLE_TIMEOUT.saturating_sub(last_request.elapsed())) {
                Ok(Ok(stream)) => stream,
                Ok(Err(error)) => return Err(failure(error)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Ok(()),
                Err(error) => return Err(failure(error)),
            };
        // A peer can reset a parked connection before we dequeue it.
        if stream.set_nodelay(true).is_err()
            || stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .is_err()
            || stream
                .set_write_timeout(Some(Duration::from_secs(10)))
                .is_err()
        {
            continue;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let bytes = read_frame(&mut stream)?;
            handle(&bytes, &secret, &java_home, &launch_dir, &mut session)
        }));
        let panicked = result.is_err();
        let (stop, code, errors) = match result {
            Ok(Ok(None)) => (false, 0, Vec::new()),
            Ok(Ok(Some(value))) => {
                requests += 1;
                last_request = Instant::now();
                value
            }
            Ok(Err(error)) => (false, 2, vec![error]),
            Err(_) => (
                true,
                2,
                vec![failure("compiler panicked; worker is stopping")],
            ),
        };
        let mut response = Vec::new();
        put_int(&mut response, code as u32);
        put_strings(&mut response, &errors);
        // A disconnected client does not invalidate cached immutable inputs.
        let sent = write_frame(&mut stream, &response).is_ok();
        if panicked {
            return Err(failure("compiler panicked"));
        }
        if stop || requests >= MAX_REQUESTS {
            return Ok(());
        }
        // Only the session thread reads frames or changes cwd. An authenticated
        // idle socket waits off the queue, so a CLI client (including --worker-stop)
        // never queues behind a daemon waiting for its next build.
        if sent && code != 2 && std::sync::Arc::strong_count(&parked) <= MAX_PARKED {
            let slot = parked.clone();
            let ready = sender.clone();
            let _ = std::thread::Builder::new().spawn(move || {
                if stream.set_read_timeout(Some(IDLE_TIMEOUT)).is_ok()
                    && matches!(stream.peek(&mut [0]), Ok(1))
                {
                    let _ = ready.send(Ok(stream));
                }
                drop(slot);
            });
        }
    }
}
