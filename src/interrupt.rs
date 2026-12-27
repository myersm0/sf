use libc::{c_int, sighandler_t};

#[allow(non_upper_case_globals)]
const held_signals: [c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

extern "C" fn outlive(_signal: c_int) {}

pub struct Held {
	previous: [sighandler_t; 3],
}

// Ctrl-C then ends only the git that sf is waiting for, since a child process
// inherits an ignored signal but not a handler
pub fn hold() -> Held {
	let handler = outlive as extern "C" fn(c_int) as sighandler_t;
	let previous = held_signals.map(|signal| unsafe {
		let previous = libc::signal(signal, handler);
		if previous == libc::SIG_IGN {
			libc::signal(signal, libc::SIG_IGN);
		}
		previous
	});
	Held { previous }
}

impl Drop for Held {
	fn drop(&mut self) {
		for (signal, previous) in held_signals.into_iter().zip(self.previous) {
			unsafe { libc::signal(signal, previous) };
		}
	}
}
