// swift-tools-version: 6.2

import PackageDescription

// The iOS app's backend. It builds and tests on macOS with `swift test` (no simulator
// needed). The screens and the player are in `ios/PatinaApp`, which depends on this.
//
// PatinaFFI is the Rust core (crates/ffi) and its generated Swift bindings; run
// `ios/build-core.sh` once before building. PatinaCore is the app's side of it: the
// command wrappers, the types the screens read, and the player shim that runs the core's
// player commands on the app's engine. It runs on the main actor. PlexKit and SeerrKit
// hold the Plex and Seerr model types the screens use.

let mainActor: [SwiftSetting] = [
    .defaultIsolation(MainActor.self),
    .enableUpcomingFeature("NonisolatedNonsendingByDefault"),
    .enableUpcomingFeature("InferIsolatedConformances"),
]

let package = Package(
    name: "PatinaKit",
    platforms: [.iOS(.v18), .macOS(.v15)],
    products: [
        .library(name: "PlexKit", targets: ["PlexKit"]),
        .library(name: "SeerrKit", targets: ["SeerrKit"]),
        .library(name: "PatinaCore", targets: ["PatinaCore"]),
        .library(name: "PatinaFFI", targets: ["PatinaFFI"]),
    ],
    targets: [
        .binaryTarget(name: "PatinaCoreFFI", path: "Frameworks/PatinaCoreFFI.xcframework"),
        .target(
            name: "PatinaFFI",
            dependencies: ["PatinaCoreFFI"],
            swiftSettings: [.swiftLanguageMode(.v5)],
            linkerSettings: [
                .linkedFramework("Security"),
                .linkedFramework("SystemConfiguration"),
                .linkedFramework("CoreFoundation"),
                .linkedLibrary("resolv"),
            ]
        ),
        .target(name: "PlexKit"),
        .target(name: "SeerrKit"),
        .target(name: "PatinaCore", dependencies: ["PlexKit", "SeerrKit", "PatinaFFI"], swiftSettings: mainActor),
        .testTarget(name: "PlexKitTests", dependencies: ["PlexKit"]),
        .testTarget(name: "PatinaFFITests", dependencies: ["PatinaFFI"]),
        .testTarget(name: "SeerrKitTests", dependencies: ["SeerrKit"]),
        .testTarget(name: "PatinaCoreTests", dependencies: ["PatinaCore"], swiftSettings: mainActor),
    ]
)
