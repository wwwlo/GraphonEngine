//! Compatibility facade. Navigation has no dependency on A-Life.
pub use graphon_navigation::{
    LocalAnchor, LocalNavLink, LocalPath, NavigationDiagnostics, NavigationError, NavigationGraph,
    NavigationSystem, OfflineTravel, Portal, PortalAdmission, RegionDefinition, RegionNavBake,
    Route, TransitScheduler, TravelStatus,
};
