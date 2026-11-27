import XCTest

/// The iPad at regular width: each console in its web console's frame (MidgardKit's
/// `WideConsoleShell`, as on the Mac), reached from its navigation. Runs on an iPad only;
/// on an iPhone it skips. With `MIDGARD_STORE_SHOTS=1` (`TEST_RUNNER_MIDGARD_STORE_SHOTS=1`
/// on the xcodebuild command line) it also keeps the App Store's iPad screenshots.
/// [FR-C-1] (owner decision 27 Nov 2026: iPad in 1.0)
final class IPadFlowTests: XCTestCase {
    private var app: XCUIApplication!
    private let consoleIds = ["midgard", "admin", "heimdall", "forge", "mimir", "bifrost"]

    override func setUpWithError() throws {
        guard UIDevice.current.userInterfaceIdiom == .pad else { throw XCTSkip("iPad only") }
        continueAfterFailure = false
        app = XCUIApplication()
        app.launchArguments = ["-MidgardUITesting", "-AppleInterfaceStyle", "Dark",
                               "-MidgardSampleInviteDismissed", "YES"]
        app.launch()
        AppNavigation.signIn(app)
    }

    override func tearDown() {
        app?.terminate()
    }

    private func element(matching pattern: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "identifier MATCHES %@", pattern)).firstMatch
    }

    private func openConsole(_ n: Int) {
        let entry = element(matching: "mg\\.[0-9]+\\.console\\.\(consoleIds[n - 1])")
        XCTAssertTrue(entry.waitForExistence(timeout: AppNavigation.timeout), "no navigation entry for console \(n)")
        entry.tap()
        let selected = app.descendants(matching: .any)["mg.console.selected"]
        let isSelected = NSPredicate(format: "value == %@", "\(n)")
        XCTAssertEqual(XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: isSelected, object: selected)], timeout: 10),
                       .completed, "console \(n) is not selected")
    }

    private func openScreen(_ slug: String) {
        let entry = element(matching: "mg\\.[0-9]+\\.screen\\.\(slug)")
        XCTAssertTrue(entry.waitForExistence(timeout: AppNavigation.timeout), "no navigation entry for screen \(slug)")
        entry.tap()
        XCTAssertTrue(app.descendants(matching: .any)["mg.detail.\(slug)"].waitForExistence(timeout: 10),
                      "the \(slug) screen did not appear")
    }

    private func shot(_ name: String) {
        guard ProcessInfo.processInfo.environment["MIDGARD_STORE_SHOTS"] == "1" else { return }
        Thread.sleep(forTimeInterval: 2.5)
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    /// Every console opens in the wide frame, and one screen of each from its navigation.
    func testEveryConsoleInTheWideFrame() {
        XCUIDevice.shared.orientation = .landscapeLeft
        openConsole(3)
        shot("01-heimdall-picture")
        openConsole(1)
        openScreen("object-fabric")
        shot("02-midgard-object-fabric")
        openConsole(2)
        openScreen("approvals")
        shot("03-admin-approvals")
        openConsole(4)
        openScreen("pipeline-builder")
        shot("04-forge-pipeline-builder")
        openConsole(5)
        openScreen("agent-studio")
        shot("05-mimir-agent-studio")
        openConsole(6)
        openScreen("release-console")
        shot("06-bifrost-release-console")
    }

    /// Portrait too: the frame fits the narrower width.
    func testPortrait() {
        XCUIDevice.shared.orientation = .portrait
        openConsole(1)
        openScreen("object-fabric")
        shot("07-midgard-portrait")
    }
}
