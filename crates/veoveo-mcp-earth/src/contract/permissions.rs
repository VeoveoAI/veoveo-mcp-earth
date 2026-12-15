//! The server's OAuth scope and permission. The permission names one action on one
//! resource type, with the access kind and risks the `ai.veoveo/authorization`
//! declaration carries; installation roles grant it and the Hub forwards it.
use veoveo_hub_sdk::registration::{Access, PermissionDefinition, Risk};
use veoveo_types::{PermissionName, Vocabulary};

/// The OAuth scope that names the server's namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Vocabulary)]
#[vocabulary(scope)]
pub enum EarthScope {
    #[vocabulary(rename = "earth")]
    Earth,
}

/// The server's permissions.
/// ```compile_fail
/// use veoveo_mcp_earth::contract::EarthPermission;
/// fn requires(_: EarthPermission) {}
/// requires("earth.globe.view");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Vocabulary)]
pub enum EarthPermission {
    /// View the globe, which streams the installation's 3D tiles, and find places with its
    /// place search, both billed to the installation, and read the server's documents.
    #[vocabulary(rename = "earth.globe.view")]
    GlobeView,
    /// Send a reroute from the Earth App to an authorized active Sim Task.
    #[vocabulary(rename = "earth.globe.control")]
    GlobeControl,
    /// Publish changes to a tenant scene.
    #[vocabulary(rename = "earth.scene.edit")]
    SceneEdit,
}

impl EarthPermission {
    /// The permission's wire name, as declared and as granted.
    pub fn name(self) -> PermissionName {
        PermissionName::parse(self.as_str()).expect("declared Earth permission spelling")
    }
}

impl PermissionDefinition for EarthPermission {
    fn resource(self) -> &'static str {
        match self {
            Self::GlobeView | Self::GlobeControl => "earth.globe",
            Self::SceneEdit => "earth.scene",
        }
    }

    fn access(self) -> Access {
        match self {
            Self::GlobeView => Access::Read,
            Self::GlobeControl | Self::SceneEdit => Access::Write,
        }
    }

    /// Every session the globe opens is a root request the tiles source bills to the
    /// installation, and so is every place search.
    fn risks(self) -> &'static [Risk] {
        match self {
            Self::GlobeView => &[Risk::Billed],
            Self::GlobeControl | Self::SceneEdit => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_follow_the_naming_form() {
        for permission in EarthPermission::ALL {
            let name = permission.as_str();
            let mut parts = name.split('.');
            assert_eq!(parts.next(), Some("earth"), "{name}");
            assert!(parts.next().is_some_and(|noun| !noun.is_empty()));
            assert!(parts.next().is_some_and(|verb| !verb.is_empty()));
            assert_eq!(parts.next(), None, "{name}");
            assert_eq!(permission.name().as_str(), name);
        }
        assert_eq!(EarthScope::Earth.as_str(), "earth");
    }
}
