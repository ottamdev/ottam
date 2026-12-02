#if DEBUG
/// `OTTAM_DEV_COMPUTER_USE=1` turns core's persisted computer-use switch on
/// once core is up, until Settings shows the switch.
enum DevComputerUse {
    static func isRequested(environment: [String: String]) -> Bool {
        environment["OTTAM_DEV_COMPUTER_USE"] == "1" && environment["OTTAM_UI_TEST_MODE"] != "1"
    }
}
#endif
