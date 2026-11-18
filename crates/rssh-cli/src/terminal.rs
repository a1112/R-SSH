use rssh_types::TerminalSize;
use std::io;

pub fn size() -> Option<TerminalSize> {
    let (columns, rows) = platform::dimensions()?;
    (columns > 0 && rows > 0).then(|| TerminalSize::new(columns, rows))
}

pub use platform::RawMode;

#[cfg(unix)]
mod platform {
    use super::io;
    use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
    use signal_hook::{
        consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM},
        iterator::{Handle, Signals},
    };

    pub fn dimensions() -> Option<(u16, u16)> {
        let ws = tcgetwinsize(io::stdin())
            .or_else(|_| tcgetwinsize(io::stdout()))
            .ok()?;
        Some((ws.ws_col, ws.ws_row))
    }

    pub struct RawMode {
        original: Termios,
        signals: Handle,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl RawMode {
        pub fn enter() -> io::Result<Self> {
            let original = tcgetattr(io::stdin())?;
            let mut raw = original.clone();
            raw.make_raw();
            let mut signals = Signals::new([SIGHUP, SIGINT, SIGQUIT, SIGTERM])?;
            let handle = signals.handle();
            let saved = original.clone();
            let worker = std::thread::Builder::new().spawn(move || {
                if let Some(signal) = signals.forever().next() {
                    let _ = tcsetattr(io::stdin(), OptionalActions::Now, &saved);
                    let _ = signal_hook::low_level::emulate_default_handler(signal);
                }
            })?;
            let guard = Self {
                original,
                signals: handle,
                worker: Some(worker),
            };
            tcsetattr(io::stdin(), OptionalActions::Now, &raw)?;
            Ok(guard)
        }
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.original);
            self.signals.close();
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::io;
    use crossterm_winapi::{ConsoleMode, Handle, ScreenBuffer};
    use std::io::IsTerminal;
    use winapi::um::wincon::{
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_PROCESSED_OUTPUT,
        ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
    };

    pub fn dimensions() -> Option<(u16, u16)> {
        let size = ScreenBuffer::current().ok()?.info().ok()?.terminal_size();
        Some((
            u16::try_from(i32::from(size.width) + 1).ok()?,
            u16::try_from(i32::from(size.height) + 1).ok()?,
        ))
    }

    pub struct RawMode {
        input: (ConsoleMode, u32),
        output: Option<(ConsoleMode, u32)>,
    }

    impl RawMode {
        pub fn enter() -> io::Result<Self> {
            let input = ConsoleMode::from(Handle::current_in_handle()?);
            let flags = input.mode()?;
            let mut guard = Self {
                input: (input, flags),
                output: None,
            };
            if io::stdout().is_terminal() {
                let output = ConsoleMode::from(Handle::current_out_handle()?);
                let flags = output.mode()?;
                output.set_mode(
                    flags | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
                )?;
                guard.output = Some((output, flags));
            }
            guard.input.0.set_mode(
                (flags & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
                    | ENABLE_VIRTUAL_TERMINAL_INPUT,
            )?;
            Ok(guard)
        }
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            let _ = self.input.0.set_mode(self.input.1);
            if let Some((output, flags)) = &self.output {
                let _ = output.set_mode(*flags);
            }
        }
    }
}
