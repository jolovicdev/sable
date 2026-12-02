//! Views of the settings drawer, artwork picker modal, add/install wizard, and deck hint bar.

mod artwork;
mod hint_bar;
mod inspector;
mod wizard;

pub use self::artwork::artwork_picker;
pub use self::hint_bar::hint_bar;
pub use self::inspector::inspector;
pub use self::wizard::wizard;
