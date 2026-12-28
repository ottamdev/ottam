// swift-tools-version: 6.2

import PackageDescription

let package = Package(
    name: "ottam",
    platforms: [
        .macOS(.v26)
    ],
    products: [
        .executable(name: "OttamApp", targets: ["OttamApp"]),
        .executable(name: "ottam", targets: ["OttamCLI"]),
        .executable(name: "OttamBackendClientTests", targets: ["OttamBackendClientTests"]),
        .library(name: "OttamAccessibility", targets: ["OttamAccessibility"]),
        .library(name: "OttamGhostty", targets: ["OttamGhostty"]),
        .library(name: "OttamInstrumentation", targets: ["OttamInstrumentation"]),
        .library(name: "OttamLocalCore", targets: ["OttamLocalCore"]),
        .library(name: "OttamMarkdownEngine", targets: ["OttamMarkdownEngine"]),
        .library(name: "OttamTranscriptFixtures", targets: ["OttamTranscriptFixtures"])
    ],
    dependencies: [
        // Protocol types, client and pure logic that also build for iOS.
        .package(path: "../shared"),
        // In-app updates. Exact pin: the release bundle embeds and signs this
        // framework's helpers, so a version bump is a reviewed change.
        .package(url: "https://github.com/sparkle-project/Sparkle", exact: "2.10.1")
    ],
    targets: [
        .binaryTarget(
            name: "GhosttyKit",
            path: "Vendor/ottam-ghostty/GhosttyKit.xcframework"
        ),
        .executableTarget(
            name: "OttamApp",
            dependencies: [
                "OttamAccessibility",
                "OttamGhostty",
                "OttamInstrumentation",
                "OttamLocalCore",
                "OttamMarkdownEngine",
                .product(name: "OttamBackendClient", package: "shared"),
                .product(name: "OttamCore", package: "shared"),
                .product(name: "OttamPresentationLogic", package: "shared"),
                .product(name: "OttamWorkspaceLogic", package: "shared"),
                .product(name: "Sparkle", package: "Sparkle")
            ],
            resources: [
                .process("../../Resources")
            ],
            linkerSettings: [
                // scripts/build-app.sh embeds Sparkle.framework here.
                .unsafeFlags(["-Xlinker", "-rpath", "-Xlinker", "@executable_path/../Frameworks"])
            ]
        ),
        .executableTarget(
            name: "OttamCLI"
        ),
        // Running Core on this Mac: the child process and its transport, home
        // paths, and pasteboard image intake.
        .target(
            name: "OttamLocalCore",
            dependencies: [
                .product(name: "OttamBackendClient", package: "shared"),
                .product(name: "OttamCore", package: "shared")
            ]
        ),
        .target(
            name: "OttamAccessibility"
        ),
        // Deterministic markdown corpora for the transcript-renderer
        // measurement gates. Foundation-only and dependency-free so the unit
        // benchmarks and the UI-test scenarios stream identical bytes — their
        // numbers are only comparable if the fixture is literally the same
        // code. The app does not link it.
        // Protocol: docs/operations/performance/transcript-renderer.md
        .target(
            name: "OttamTranscriptFixtures"
        ),
        // Signpost schema and body-evaluation counters for the
        // transcript-renderer gates. A leaf so both the app and the markdown
        // engine can instrument the stable seams used by the native renderer.
        // Protocol: docs/operations/performance/transcript-renderer.md
        .target(
            name: "OttamInstrumentation"
        ),
        // Renderer-neutral Markdown parsing, styling, tokenization and image
        // loading. Ownership boundaries:
        // docs/architecture/app/chat/transcript/markdown-renderer.md.
        .target(
            name: "OttamMarkdownEngine",
            dependencies: ["OttamInstrumentation"]
        ),
        .target(
            name: "OttamGhostty",
            dependencies: ["GhosttyKit"],
            linkerSettings: [
                .linkedLibrary("c++"),
                .linkedFramework("Metal"),
                .linkedFramework("QuartzCore"),
                .linkedFramework("IOSurface"),
                .linkedFramework("UniformTypeIdentifiers"),
                .linkedFramework("Carbon")
            ]
        ),
        .executableTarget(
            name: "OttamBackendClientTests",
            dependencies: [
                "OttamLocalCore",
                .product(name: "OttamBackendClient", package: "shared"),
                .product(name: "OttamCore", package: "shared")
            ],
            path: "Tests/OttamBackendClientTests"
        ),
        .testTarget(
            name: "OttamLocalCoreTests",
            dependencies: ["OttamLocalCore"],
            path: "Tests/OttamLocalCoreTests"
        ),
        .testTarget(
            name: "OttamMarkdownEngineTests",
            dependencies: [
                "OttamInstrumentation",
                "OttamMarkdownEngine",
                "OttamTranscriptFixtures"
            ],
            path: "Tests/OttamMarkdownEngineTests"
        ),
        .testTarget(
            name: "OttamAppTests",
            dependencies: ["OttamApp"],
            path: "Tests/OttamAppTests"
        )
    ],
    swiftLanguageModes: [.v5]
)
