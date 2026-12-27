// swift-tools-version: 6.2

import PackageDescription

// Swift that builds for macOS and iOS. It has no dependencies and uses no
// AppKit, UIKit or child processes; code that needs one of those belongs to the
// app that needs it.
let package = Package(
    name: "OttamShared",
    platforms: [
        .macOS(.v26),
        .iOS(.v26)
    ],
    products: [
        .library(name: "OttamBackendClient", targets: ["OttamBackendClient"]),
        .library(name: "OttamCore", targets: ["OttamCore"]),
        .library(name: "OttamPresentationLogic", targets: ["OttamPresentationLogic"]),
        .library(name: "OttamWorkspaceLogic", targets: ["OttamWorkspaceLogic"])
    ],
    targets: [
        .target(
            name: "OttamCore"
        ),
        // The generated protocol types and the typed connection to Core, over
        // whichever transport the app supplies.
        .target(
            name: "OttamBackendClient",
            dependencies: ["OttamCore"]
        ),
        // Pure, synchronous Workspace rules — sidebar grouping and working-root
        // resolution. Kept out of the app target so it stays testable and free
        // of SwiftUI; depends only on the generated protocol types.
        .target(
            name: "OttamWorkspaceLogic",
            dependencies: ["OttamBackendClient"]
        ),
        // Pure app-wide presentation decisions. Views consume these typed
        // values; native tests own their full state matrices without mounting
        // SwiftUI or launching Ottam.
        .target(
            name: "OttamPresentationLogic",
            dependencies: ["OttamBackendClient", "OttamWorkspaceLogic"]
        ),
        .testTarget(
            name: "OttamBackendTransportTests",
            dependencies: ["OttamBackendClient"]
        ),
        .testTarget(
            name: "OttamWorkspaceLogicTests",
            dependencies: ["OttamWorkspaceLogic"]
        ),
        .testTarget(
            name: "OttamPresentationLogicTests",
            dependencies: ["OttamPresentationLogic"]
        )
    ],
    swiftLanguageModes: [.v5]
)
