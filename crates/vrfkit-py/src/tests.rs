#![forbid(unsafe_code)]

use super::*;
use std::io::Write;

#[test]
fn resumed_python_after_unwind() {
    struct PanicOnDrop;
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("synthetic payload destructor");
        }
    }

    Python::initialize();
    Python::attach(|py| {
        let bytes = PyBytes::new(py, b"x");
        let err = input::run::<()>(py, &bytes, 1, |_| panic!("synthetic")).unwrap_err();
        assert!(err.is_instance_of::<error::VrfDecodeError>(py));
        assert_eq!(err.value(py).to_string(), "replay processing failed");
        let err =
            input::run::<()>(py, &bytes, 1, |_| std::panic::panic_any(PanicOnDrop)).unwrap_err();
        assert!(err.is_instance_of::<error::VrfDecodeError>(py));
        assert_eq!(input::run(py, &bytes, 1, |_| Ok(7)).unwrap(), 7);
    });
}

#[test]
fn inner_limit_survives_checkpoint_context() {
    let fault = vrfkit::Fault::Checkpoint {
        checkpoint_id: Some("synthetic".into()),
        checkpoint_index: 0,
        error: Box::new(vrfkit::Fault::CheckpointIndexLimit { limit: 0 }),
    };
    Python::initialize();
    Python::attach(|py| {
        assert!(error::classify(fault).is_instance_of::<error::VrfLimitError>(py));
    });
}

#[test]
fn output_rejects_an_entire_overflowing_write() {
    let mut out = projection::Output::<3>::default();
    out.write_all(b"{}").unwrap();
    assert_eq!(
        out.write_all(b"xx").unwrap_err().kind(),
        std::io::ErrorKind::FileTooLarge
    );
    out.write_all(b"\n").unwrap();
    assert!(out.write_all(b"x").is_err());
    out.flush().unwrap();
}
