pub struct PlatformPointerProbe;

impl Default for PlatformPointerProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformPointerProbe {
    pub fn new() -> Self {
        Self
    }

    pub fn is_supported(&self) -> bool {
        false
    }

    pub fn query_physical(&self) -> Option<(i32, i32)> {
        None
    }
}
