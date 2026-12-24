//! Starting a process that outlives this one and holds nothing of it.

#[cfg(any(windows, test))]
use std::ffi::{OsStr, OsString};
use std::io;
use std::process::Command;

#[cfg(not(windows))]
pub(super) fn start(command: &mut Command) -> io::Result<()> {
    command.spawn().map(drop)
}

/// A child's environment: this process's `variables` with a `Command`'s `changes`, sorted by name
/// ignoring case as `CreateProcessW` requires.
#[cfg(any(windows, test))]
fn environment<'a>(
    mut variables: Vec<(OsString, OsString)>,
    changes: impl Iterator<Item = (&'a OsStr, Option<&'a OsStr>)>,
) -> Vec<(OsString, OsString)> {
    for (name, value) in changes {
        variables.retain(|(known, _)| !known.eq_ignore_ascii_case(name));
        if let Some(value) = value {
            variables.push((name.to_owned(), value.to_owned()));
        }
    }
    variables.sort_by_key(|(name, _)| name.to_ascii_uppercase());
    variables
}

/// `Command` hands a Windows child every inheritable handle: this process's own output, and any
/// its caller left in it, as a redirecting `cmd` or an older `cairn update` does. Whoever reads
/// that output to its end would wait for the child. `Command` has no stable switch for this, so
/// the system is asked itself. The child gets no standard handles, the program, arguments,
/// environment changes and folder of `command`, and a console without a window: with none at all,
/// every PowerShell it runs would open one of its own, which flashes on screen.
#[cfg(windows)]
pub(super) fn start(command: &mut Command) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};

    const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const STARTF_USESTDHANDLES: u32 = 0x0000_0100;

    /// `STARTUPINFOW`: only its size and the flag for the (absent) standard handles are set.
    #[repr(C)]
    struct StartupInfo {
        size: u32,
        reserved: *const u16,
        desktop: *const u16,
        title: *const u16,
        geometry: [u32; 7],
        flags: u32,
        show_window: u16,
        reserved_size: u16,
        reserved_bytes: *const u8,
        standard_handles: [*mut c_void; 3],
    }

    /// `PROCESS_INFORMATION`.
    #[repr(C)]
    struct ProcessInformation {
        process: *mut c_void,
        thread: *mut c_void,
        process_id: u32,
        thread_id: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateProcessW(
            application: *const u16,
            command_line: *mut u16,
            process_attributes: *const c_void,
            thread_attributes: *const c_void,
            inherit_handles: i32,
            creation_flags: u32,
            environment: *const u16,
            current_directory: *const u16,
            startup_info: *const StartupInfo,
            process_information: *mut ProcessInformation,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    let wide = |text: &OsStr| text.encode_wide().chain([0]).collect::<Vec<u16>>();
    let program = wide(command.get_program());
    let folder = command.get_current_dir().map(|dir| wide(dir.as_os_str()));

    // The program's path holds no quote, and the arguments given here need none.
    let mut line = vec![u16::from(b'"')];
    line.extend(command.get_program().encode_wide());
    line.push(u16::from(b'"'));
    for argument in command.get_args() {
        line.push(u16::from(b' '));
        line.extend(argument.encode_wide());
    }
    line.push(0);

    let mut block = Vec::new();
    for (name, value) in environment(std::env::vars_os().collect(), command.get_envs()) {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);

    let startup = StartupInfo {
        size: size_of::<StartupInfo>() as u32,
        reserved: null(),
        desktop: null(),
        title: null(),
        geometry: [0; 7],
        flags: STARTF_USESTDHANDLES,
        show_window: 0,
        reserved_size: 0,
        reserved_bytes: null(),
        standard_handles: [null_mut(); 3],
    };
    let mut child = ProcessInformation {
        process: null_mut(),
        thread: null_mut(),
        process_id: 0,
        thread_id: 0,
    };
    // SAFETY: every pointer is to a value that lives past the call, the strings and the block end
    // in the zeros the system expects, and the two structures match its layout.
    let started = unsafe {
        CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            block.as_ptr(),
            folder.as_ref().map_or(null(), |folder| folder.as_ptr()),
            &startup,
            &mut child,
        )
    };
    if started == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both handles were just opened by the call above and are used by nothing else.
    unsafe {
        CloseHandle(child.process);
        CloseHandle(child.thread);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Upper case decides: "AB" comes before "A_B", which lower case would turn around.
    #[test]
    fn the_windows_environment_is_sorted_by_name_ignoring_case() {
        let own = [
            ("b", "1"),
            ("Path", "p"),
            ("A_b", "2"),
            ("ab", "3"),
            ("TEMP", "t"),
        ]
        .map(|(name, value)| (name.into(), value.into()));
        let changes = [
            ("CAIRN_CONFIG", Some("c")),
            ("path", None),
            ("Temp", Some("u")),
        ]
        .map(|(name, value)| (OsStr::new(name), value.map(OsStr::new)));
        let made = environment(own.into(), changes.into_iter());
        let expected = [
            ("ab", "3"),
            ("A_b", "2"),
            ("b", "1"),
            ("CAIRN_CONFIG", "c"),
            ("Temp", "u"),
        ]
        .map(|(name, value)| (name.into(), value.into()));
        assert_eq!(made, expected);
    }
}
