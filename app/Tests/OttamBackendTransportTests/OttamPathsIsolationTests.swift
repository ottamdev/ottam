import Testing
@testable import OttamBackendClient

@Suite("Isolated dev home guard")
struct OttamPathsIsolationTests {
    @Test func devInstanceWithoutHomeIsRefused() {
        #expect(OttamPaths.isolatedHomeIsMissing(bundleIdentifier: "dev.ottam.Ottam.dev.wabc", environment: [:]))
        #expect(OttamPaths.isolatedHomeIsMissing(
            bundleIdentifier: "dev.ottam.Ottam.dev.wabc",
            environment: ["OTTAM_HOME": "  "]
        ))
    }

    @Test func devInstanceWithHomeRuns() {
        #expect(!OttamPaths.isolatedHomeIsMissing(
            bundleIdentifier: "dev.ottam.Ottam.dev.wabc",
            environment: ["OTTAM_HOME": "/tmp/instance/home"]
        ))
    }

    @Test func otherBundlesKeepTheDefaultHome() {
        for identifier in ["dev.ottam.Ottam", "dev.ottam.Ottam.ui-test.w1.r1", "dev.ottam.Ottam.ui-test-source", nil] {
            #expect(!OttamPaths.isolatedHomeIsMissing(bundleIdentifier: identifier, environment: [:]))
        }
    }
}
