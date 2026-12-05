pub mod cards;
pub mod debug;
pub mod doctor;
pub mod infra;
mod lines;
pub mod network;
pub mod observer;

/// How the command line program ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    Success,
    Failure,
    DoctorFoundFailedCheck,
}

impl From<ExitStatus> for u8 {
    fn from(status: ExitStatus) -> Self {
        match status {
            ExitStatus::Success => 0,
            ExitStatus::Failure => 1,
            ExitStatus::DoctorFoundFailedCheck => 3,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ExitStatus;

    #[test]
    fn exit_codes_are_those_of_spec_3_13() {
        let expected = [
            (ExitStatus::Success, 0_u8),
            (ExitStatus::Failure, 1),
            (ExitStatus::DoctorFoundFailedCheck, 3),
        ];
        for (status, code) in expected {
            assert_eq!(u8::from(status), code);
        }
    }
}
