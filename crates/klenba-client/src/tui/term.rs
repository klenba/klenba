//! Taking the terminal over, and giving it back however the screen ends.

/// Runs `restore` when dropped: on a normal exit, on an error, and when a panic unwinds.
pub struct Restoring<F: FnMut()>(F);

impl<F: FnMut()> Restoring<F> {
    pub fn new(restore: F) -> Restoring<F> {
        Restoring(restore)
    }
}

impl<F: FnMut()> Drop for Restoring<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// The full screen: raw mode and the alternate screen, until the guard is dropped.
/// `ratatui::init` also puts the terminal back before a panic message is printed.
pub fn take() -> (ratatui::DefaultTerminal, Restoring<impl FnMut()>) {
    let terminal = ratatui::init();
    (terminal, Restoring::new(ratatui::restore))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn given_back_on_a_normal_exit() {
        let given = Cell::new(0);
        {
            let _guard = Restoring::new(|| given.set(given.get() + 1));
            assert_eq!(given.get(), 0);
        }
        assert_eq!(given.get(), 1);
    }

    #[test]
    fn given_back_when_a_panic_unwinds() {
        let given = Cell::new(0);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = Restoring::new(|| given.set(given.get() + 1));
            panic!("the screen failed");
        }));
        assert!(result.is_err());
        assert_eq!(given.get(), 1);
    }

    #[test]
    fn given_back_on_an_early_return() {
        let given = Cell::new(0);
        let run = || -> Result<(), ()> {
            let _guard = Restoring::new(|| given.set(given.get() + 1));
            Err(())?;
            Ok(())
        };
        assert!(run().is_err());
        assert_eq!(given.get(), 1);
    }
}
