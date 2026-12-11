//! The export's Angular component, over the element. Not built yet: the `angular` wrapper is
//! written by its own change, which removes this error.

use super::ExportError;
use crate::props::PropsSchema;

/// The component's source.
pub(super) fn source(
    _tag: &str,
    _class: &str,
    _props: &PropsSchema,
    _typed: bool,
) -> Result<String, ExportError> {
    Err(ExportError::FrameworkNotBuilt("Angular".to_owned()))
}
