import XCTest

/// The walk-through App Review asked for (guideline 2.1), on the Mac, recorded by
/// `AppWindowRecorder` (Midgard's own windows only): launch and set-up; the sign-in screen
/// (a server, or the sample workspace); the sample workspace; Heimdall's map and 3D globe;
/// an action authorised through the human gate; a screen in each other console; Your
/// Data. Runs only when asked (`TEST_RUNNER_MIDGARD_REVIEW_WALKTHROUGH=1`); the video is
/// kept in the result bundle as an attachment.
final class ReviewWalkthroughTests: XCTestCase {
    private var app: XCUIApplication!

    override func setUpWithError() throws {
        guard ProcessInfo.processInfo.environment["MIDGARD_REVIEW_WALKTHROUGH"] == "1" else {
            throw XCTSkip("review walk-through not requested")
        }
        continueAfterFailure = true
    }

    override func tearDown() {
        app?.terminate()
    }

    private func pause(_ seconds: TimeInterval = 2.5) { Thread.sleep(forTimeInterval: seconds) }

    /// Runs `body` and waits for it, keeping the test on the main thread.
    private func wait(_ timeout: TimeInterval = 30, _ body: @escaping @Sendable () async throws -> Void) {
        let done = expectation(description: "async step")
        Task {
            do { try await body() } catch { XCTFail("\(error)") }
            done.fulfill()
        }
        wait(for: [done], timeout: timeout)
    }

    private func click(_ id: String, timeout: TimeInterval = 10) {
        let e = Nav.element(app, id)
        if e.waitForExistence(timeout: timeout) { e.click() }
    }

    func testWalkthrough() throws {
        app = XCUIApplication()
        app.launchArguments = ["-MidgardUITesting", "-AppleInterfaceStyle", "Dark"] + Nav.freshLaunch
        app.launch()
        XCTAssertTrue(app.windows.firstMatch.waitForExistence(timeout: 20))
        let movie = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("midgard-core-mac-review.mp4")
        let recorder = AppWindowRecorder(url: movie)
        wait { try await recorder.start(bundleID: "io.veldris.midgard") }
        pause(2.5)

        // First launch: set up the encrypted store; the sign-in screen; the sample workspace.
        click("mg.0.enrol")
        pause(2)
        if Nav.element(app, "mg.signin.sample").waitForExistence(timeout: 15) {
            pause(4)
            click("mg.signin.sample")
            pause(2.5)
        }
        let persona = Nav.personaButton(app)
        if persona.waitForExistence(timeout: 10) { persona.click() }
        XCTAssertTrue(Nav.element(app, "mg.console.selected").waitForExistence(timeout: 20))
        pause(3)

        // Heimdall: the operating picture, the map and the 3D globe.
        Nav.openConsole(app, 3)
        pause(3)
        Nav.openMap(app)
        click("mg.heimdall.region.uk-ireland", timeout: 5)
        pause(7)
        Nav.openThreeD(app)
        click("mg.heimdall.region.north-sea", timeout: 5)
        click("mg.heimdall.3d.style.satellite", timeout: 5)
        pause(8)

        // An action authorised through the human approval step.
        Nav.openScreen(app, "workflows")
        pause(2)
        click("mg.heimdall.workflows.table.row.W-0913")
        pause(2.5)
        click("mg.heimdall.workflows.authorise")
        pause(3.5)

        // A screen in each of the other consoles.
        Nav.openConsole(app, 1)
        pause(3.5)
        Nav.openConsole(app, 2)
        pause(3.5)
        Nav.openConsole(app, 4)
        Nav.openScreen(app, "pipeline-builder")
        pause(3.5)
        Nav.openConsole(app, 5)
        Nav.openScreen(app, "agent-studio")
        pause(3.5)
        Nav.openConsole(app, 6)
        pause(3.5)

        // Your Data: connect a server, import JSON, add a feed.
        app.typeKey("d", modifierFlags: [.command, .shift])
        let data = app.windows["Your Data"].firstMatch
        if data.waitForExistence(timeout: 10) {
            pause(3)
            for _ in 0..<3 { data.scrollViews.firstMatch.scroll(byDeltaX: 0, deltaY: -260); pause(2) }
        }
        pause(2)

        wait(60) { await recorder.stop() }
        let attachment = XCTAttachment(contentsOfFile: movie)
        attachment.name = "midgard-core-mac-review"
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
