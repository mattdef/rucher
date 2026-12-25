use super::*;

pub fn cycle_runtime_mode(current: RuntimeMode, delta: isize) -> RuntimeMode {
    cycle_runtime_mode_in(&RuntimeMode::ALL, current, delta)
}

pub fn cycle_runtime_mode_in(
    modes: &[RuntimeMode],
    current: RuntimeMode,
    delta: isize,
) -> RuntimeMode {
    if modes.is_empty() {
        return current;
    }
    let index = modes.iter().position(|mode| *mode == current).unwrap_or(0) as isize;
    modes[((index + delta).rem_euclid(modes.len() as isize)) as usize]
}

pub fn runtime_mode_label(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ReadOnly => "readOnly (lecture seule)",
        RuntimeMode::AutoAcceptEdits => "autoAcceptEdits (édits auto)",
        RuntimeMode::Auto => "auto (sandbox/permissions)",
        RuntimeMode::FullAccess => "fullAccess (accès complet)",
    }
}
