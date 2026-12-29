//! Net field export groups: one object path each, with a sparse table of
//! [`NetFieldExport`] descriptors keyed by handle.

use core::fmt::Write as _;

/// An `FName`'s instance number is its displayed suffix plus one: 0 renders
/// the bare name, `N` renders `Name_{N-1}`. A negative number has no display
/// form and is appended as is, never wrapped into a plausible suffix
/// (`vrf-decode`'s reader rejects one; the schema must still name the field).
pub(crate) fn render_fname(mut name: String, number: i32) -> String {
    match number {
        0 => name,
        n if n > 0 => {
            name.push('_');
            let _ = write!(&mut name, "{}", n - 1);
            name
        }
        n => {
            name.push('_');
            let _ = write!(&mut name, "{n}");
            name
        }
    }
}

/// One replicated-field descriptor within a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetFieldExport {
    /// The key content blocks name this field by.
    pub handle: u32,
    /// Checksum the engine uses to detect schema drift between client and server.
    pub compatible_checksum: u32,
    /// Human-readable field name (e.g. `"IndicatorLocation"`).
    pub name: String,
}

/// Field exports sharing an object path. The first appearance carries the path
/// and slot count; later frames reuse `path_name_index` to add or overwrite
/// fields, and a re-export can grow the group.
#[derive(Debug, Clone)]
pub struct NetFieldExportGroup {
    /// The group's full object path.
    pub path: String,
    /// The index later frames use instead of the path string.
    pub path_name_index: u32,
    /// Indexed by handle; the length is the declared slot count.
    pub fields: Vec<Option<NetFieldExport>>,
}

impl NetFieldExportGroup {
    /// Create a new group with `capacity` empty field slots.
    pub fn new(path: String, path_name_index: u32, capacity: u32) -> Self {
        Self {
            path,
            path_name_index,
            fields: vec![None; capacity as usize],
        }
    }

    /// Number of declared field slots (including unfilled ones).
    #[must_use]
    pub fn len(&self) -> u32 {
        self.fields.len() as u32
    }

    /// Whether no field slots have been declared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// The field at `handle`; `None` if out of range or unpopulated.
    #[must_use]
    pub fn get_field(&self, handle: u32) -> Option<&NetFieldExport> {
        self.fields.get(handle as usize)?.as_ref()
    }

    /// Verify the adjacent repeated-name declaration of a primitive array.
    /// The parent can itself be nested. Its live checksum seeds the child,
    /// including any enclosing struct dependence. Supply the exact C++ type
    /// spelling and, only for enum-backed elements, its checksum width.
    /// The caller still verifies the parent identity and receiver.
    #[must_use]
    pub fn repeated_array_element(
        &self,
        parent: u32,
        cpp_type: &str,
        enum_width: Option<u8>,
    ) -> Option<&NetFieldExport> {
        let child = parent.checked_add(1)?;
        let outer = self.get_field(parent)?;
        let inner = self.get_field(child)?;
        let seed = outer.compatible_checksum;
        if outer.handle != parent
            || inner.handle != child
            || seed == 0
            || inner.compatible_checksum == 0
            || inner.name != outer.name
        {
            return None;
        }
        let expected = match enum_width {
            Some(width) => crate::enum_checksum(&inner.name, cpp_type, seed, width)?,
            None => crate::property_checksum(&inner.name, cpp_type, seed)?,
        };
        (inner.compatible_checksum == expected).then_some(inner)
    }

    /// Insert or overwrite the field at its handle. An out-of-range handle
    /// returns `false`; the caller counts it.
    pub fn set_field(&mut self, field: NetFieldExport) -> bool {
        let idx = field.handle as usize;
        if idx >= self.fields.len() {
            return false;
        }
        self.fields[idx] = Some(field);
        true
    }

    /// Populated fields, in handle order.
    pub fn populated_fields(&self) -> impl Iterator<Item = &NetFieldExport> {
        self.fields.iter().filter_map(|slot| slot.as_ref())
    }

    /// Move `incoming`'s populated slots over this group's, growing it to
    /// `incoming`'s length if that is larger; holes leave slots alone.
    pub(crate) fn merge_slots(&mut self, incoming: Vec<Option<NetFieldExport>>) {
        if incoming.len() > self.fields.len() {
            self.fields.resize(incoming.len(), None);
        }
        for (index, slot) in incoming.into_iter().enumerate() {
            if let Some(field) = slot {
                self.fields[index] = Some(field);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::render_fname;

    #[test]
    fn render_fname_positive_and_zero() {
        assert_eq!(render_fname("Foo".into(), 0), "Foo");
        assert_eq!(render_fname("Foo".into(), 1), "Foo_0");
        assert_eq!(render_fname("Foo".into(), 3), "Foo_2");
    }

    /// Rendered as-is, not wrapped: `i32::MIN.wrapping_sub(1)` is `i32::MAX`,
    /// which reads as a normal suffix.
    #[test]
    fn render_fname_negative_is_not_wrapped_into_a_plausible_suffix() {
        assert_eq!(render_fname("Foo".into(), -1), "Foo_-1");
        assert_eq!(render_fname("Foo".into(), i32::MIN), "Foo_-2147483648");
    }
}
