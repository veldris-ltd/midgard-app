import XCTest

/// The walk-through App Review asked for (guideline 2.1, 28 Nov 2026), paced for a screen
/// recording on a physical iPhone: from the Home Screen, launch; set up; the sign-in screen
/// (a server, or the sample workspace); sign in to the sample workspace; Heimdall's picture, map and 3D globe; an action authorised through the
/// human gate; a screen in each other console; Your Data. Runs only when asked
/// (`MIDGARD_REVIEW_WALKTHROUGH=1`, so `TEST_RUNNER_MIDGARD_REVIEW_WALKTHROUGH=1` on the
/// xcodebuild command line); skipped in every ordinary run.
final class ReviewWalkthroughTests: XCTestCase {
    private var app: XCUIApplication!

    override func setUpWithError() throws {
        guard ProcessInfo.processInfo.environment["MIDGARD_REVIEW_WALKTHROUGH"] == "1" else {
            throw XCTSkip("review walk-through not requested")
        }
        continueAfterFailure = true
    }

    private func pause(_ seconds: TimeInterval = 2.5) { Thread.sleep(forTimeInterval: seconds) }

    private func element(_ id: String) -> XCUIElement { app.descendants(matching: .any)[id] }

    private func reveal(_ e: XCUIElement) {
        for _ in 0..<4 where !e.isHittable { app.swipeUp(); pause(0.8) }
    }

    private func choose(_ menu: String, _ item: String) {
        let button = element(menu)
        guard button.waitForExistence(timeout: AppNavigation.timeout) else { return }
        button.tap()
        pause(1.2)
        let entry = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", item)).firstMatch
        if entry.waitForExistence(timeout: AppNavigation.timeout) { entry.tap() }
    }

    func testWalkthrough() {
        // The Home Screen, then the launch.
        XCUIDevice.shared.press(.home)
        pause(1.5)
        app = XCUIApplication()
        app.launchArguments = ["-MidgardUITesting"]
        app.launch()
        pause(3)
        // First launch: set up the encrypted store; then the sign-in screen, with the
        // organisation's server first and the sample workspace below.
        if AppNavigation.enrolButton(app).waitForExistence(timeout: AppNavigation.timeout) {
            pause(1.5)
            AppNavigation.enrolButton(app).tap()
        }
        if AppNavigation.sampleButton(app).waitForExistence(timeout: AppNavigation.timeout) {
            pause(4)
            AppNavigation.sampleButton(app).tap()
            pause(2.5)
        }
        AppNavigation.signIn(app)
        pause(3)

        // Heimdall: the operating picture, then the map and the 3D globe.
        AppNavigation.openPicture(app)
        pause(3)
        AppNavigation.openMap(app)
        choose("mg.heimdall.region", "UK & IRELAND")
        pause(7)
        AppNavigation.openThreeD(app)
        choose("mg.heimdall.region", "NORTH SEA")
        choose("mg.heimdall.3d.style", "SATELLITE")
        pause(8)

        // An action authorised through the human approval step.
        AppNavigation.open(app, console: 3, "workflows")
        pause(2)
        let row = element("mg.heimdall.workflows.table.row.W-0913")
        reveal(row)
        row.tap()
        pause(2.5)
        let authorise = element("mg.heimdall.workflows.authorise")
        if authorise.waitForExistence(timeout: AppNavigation.timeout) {
            reveal(authorise)
            pause(1.5)
            authorise.tap()
            pause(3.5)
        }
        let done = app.buttons["mg.inspector.done"].firstMatch
        if done.exists { done.tap() }
        pause(1.5)

        // A screen in each of the other consoles.
        AppNavigation.open(app, console: 1, "object-fabric")
        pause(3.5)
        AppNavigation.open(app, console: 2, "approvals")
        pause(3.5)
        AppNavigation.open(app, console: 4, "pipeline-builder")
        pause(3.5)
        AppNavigation.open(app, console: 5, "agent-studio")
        pause(3.5)
        AppNavigation.open(app, console: 6, "release-console")
        pause(3.5)

        // Your Data: connect a data server, import JSON, add a feed.
        AppNavigation.sessionMenu(app, "mg.session.yourdata")
        pause(3)
        let sheet = app.scrollViews.firstMatch
        for _ in 0..<3 { sheet.swipeUp(velocity: .slow); pause(2) }
        pause(2)
    }
}
