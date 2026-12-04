import AppKit
import UniformTypeIdentifiers
@preconcurrency import MidgardCore
import MidgardKit
import SwiftUI

/// A window's root: the session's screens by phase (MidgardKit's `SessionRootView`:
/// the source banner, enrolment, sign-in, lock, the status chips) and, signed in, the
/// console shell, over a status line that carries the audit's hooks: `mg.motion`
/// (reduced/full) in every phase, with every animation disabled when motion is
/// reduced, and `mg.console.selected` (1…6) once signed in. [FR-C-1] [RC-49] [AC-C-11]
struct RootView: View {
    @ObservedObject var model: AppModel
    @Binding var route: ConsoleRoute
    @Environment(\.accessibilityReduceMotion) private var systemReduceMotion

    var body: some View {
        let reduced = MotionPolicy.reduced(system: systemReduceMotion)
        VStack(spacing: 0) {
            SessionRootView(model: model, openYourData: { openWindow(id: YourDataWindow.id) }) { persona in
                ConsoleShell(model: model, persona: persona, route: $route)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            Divider()
            StatusLine(reduced: reduced, console: model.isUnlocked ? route.clamped : nil)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text("Midgard"))
        // The one window set-up, run again once signed in (the split view it names
        // exists only then) and on each route change (the columns are rebuilt).
        .background(WindowSetup(signedIn: model.isUnlocked, route: route.clamped))
        .transaction { transaction in
            if reduced {
                transaction.animation = nil
                transaction.disablesAnimations = true
            }
        }
        .focusedSceneValue(\.consoleRoute, $route)
        // Files dropped on the window are imported (Your Data), and Your Data opens to
        // say what came of it.
        .onDrop(of: [.fileURL], isTargeted: nil) { providers in
            Self.urls(from: providers) { urls in
                guard !urls.isEmpty else { return }
                openWindow(id: YourDataWindow.id)
                Task { await model.userData.importFiles(urls) }
            }
            return true
        }
    }

    @Environment(\.openWindow) private var openWindow

    /// The file URLs of a drop, on the main actor once all have loaded.
    static func urls(from providers: [NSItemProvider], _ done: @escaping @MainActor ([URL]) -> Void) {
        let group = DispatchGroup()
        let lock = NSLock()
        var urls: [URL] = []
        for p in providers where p.canLoadObject(ofClass: URL.self) {
            group.enter()
            _ = p.loadObject(ofClass: URL.self) { url, _ in
                if let url, url.isFileURL {
                    lock.lock()
                    urls.append(url)
                    lock.unlock()
                }
                group.leave()
            }
        }
        group.notify(queue: .main) { MainActor.assumeIsolated { done(urls) } }
    }
}

/// The window's status line: which console is shown ("Console 1 of 6",
/// `mg.console.selected` = 1…6) and whether animations run ("Animations off (Reduce
/// Motion)", `mg.motion` = reduced/full). Visible text, so VoiceOver and the contrast
/// audit see what the UI tests read. [RC-49] [AC-C-11]
struct StatusLine: View {
    let reduced: Bool
    let console: ConsoleRoute?

    var body: some View {
        HStack(spacing: MGSpace.s4) {
            if let console {
                Text("Console \(console.selectedValue) of \(ConsoleCatalog.consoles.count): \(ConsoleCatalog.console(console).name)")
                    .accessibilityValue(Text(console.selectedValue))
                    .accessibilityIdentifier("mg.console.selected")
            }
            Spacer(minLength: MGSpace.s2)
            Text(reduced ? "Animations off (Reduce Motion)" : "Animations on")
                .accessibilityValue(Text(reduced ? "reduced" : "full"))
                .accessibilityIdentifier("mg.motion")
        }
        // The heading token on the console's own sunken surface: over the window's
        // background, which macOS tints with the desktop picture, the house sans failed
        // the contrast audit at random once the bundled fonts were registered.
        .font(MGFonts.sans(.footnote).weight(.medium))
        .foregroundStyle(MGStyle.text)
        .padding(.horizontal, MGSpace.s3)
        .padding(.vertical, MGSpace.s1)
        .background(MGWeb.bgSunken)
    }
}

/// Window set-up SwiftUI on macOS 14 has no modifier for: hide the title text (the
/// title itself stays; `.toolbar(removing: .title)` is macOS 15), and name the AppKit
/// containers NavigationSplitView makes, which VoiceOver otherwise announces as bare
/// groups (the screen-reader audit's "Element has no description"): the split view
/// and each column's own group (its hosting view) only, never the groups SwiftUI makes
/// inside a column, which carry the screen's own labels.
struct WindowSetup: NSViewRepresentable {
    /// Whether the console shell (and its split view) is shown: set-up runs again when
    /// it changes.
    let signedIn: Bool
    /// The window's route: set-up runs again when it changes.
    let route: ConsoleRoute

    struct State: Equatable {
        let signedIn: Bool
        let route: ConsoleRoute
    }

    final class Coordinator { var state: State? }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        context.coordinator.state = State(signedIn: signedIn, route: route)
        Self.schedule(view)
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {
        let state = State(signedIn: signedIn, route: route)
        guard context.coordinator.state != state else { return }
        context.coordinator.state = state
        Self.schedule(view)
    }

    /// Once the view is in its window, and again once the split view has laid out its
    /// columns.
    private static func schedule(_ view: NSView) {
        DispatchQueue.main.async { setUp(view.window) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { setUp(view.window) }
    }

    static let columnNames = ["Consoles", "Screen", "Details"]

    static func setUp(_ window: NSWindow?) {
        guard let window, let content = window.contentView else { return }
        window.titleVisibility = .hidden
        name(content, "Midgard window")
        for split in descendants(of: content).compactMap({ $0 as? NSSplitView }) {
            name(split, "Console columns")
            for (index, column) in split.arrangedSubviews.enumerated() {
                // The column's wrapper has no role; the group VoiceOver meets is the
                // column's hosting view, the first group inside it. Nothing deeper:
                // SwiftUI's own groups carry the screen's labels.
                if let group = firstGroup(in: column) {
                    name(group, index < columnNames.count ? columnNames[index] : "Column")
                }
            }
        }
    }

    /// The shallowest group at or under `view` (breadth first).
    private static func firstGroup(in view: NSView) -> NSView? {
        var level = [view]
        while !level.isEmpty {
            if let group = level.first(where: { $0.accessibilityRole() == .group }) { return group }
            level = level.flatMap(\.subviews)
        }
        return nil
    }

    /// Label an unlabelled group; leave everything else as it is.
    private static func name(_ view: NSView, _ label: String) {
        guard view.accessibilityRole() == .group, (view.accessibilityLabel() ?? "").isEmpty else { return }
        view.setAccessibilityLabel(label)
    }

    private static func descendants(of view: NSView) -> [NSView] {
        view.subviews + view.subviews.flatMap { descendants(of: $0) }
    }
}

/// Signed in: the six consoles in their web consoles' frames (MidgardKit's
/// `WideConsoleShell`, shared with the iPad), with this app's persona menu. [FR-C-1]
struct ConsoleShell: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @Binding var route: ConsoleRoute

    var body: some View {
        WideConsoleShell(model: model, persona: persona, route: $route,
                         menu: AnyView(PersonaMenu(model: model, persona: persona)))
    }
}

/// The signed-in persona, and what can be done as them: switch persona, go offline or
/// online, sync now, lock. The same actions are in the Session menu with shortcuts.
struct PersonaMenu: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo

    var body: some View {
        let offline = model.isOffline
        Menu {
            if let live = model.userData.live {
                Section("Signed in to \(live.host) as \(live.subject)") {}
            }
            Section(model.userData.live == nil ? "Switch persona" : "Sample persona (the screens not served live)") {
                ForEach(model.personas, id: \.id) { other in
                    Button(other.display) { Task { await model.switchPersona(other) } }
                        .disabled(other.id == persona.id)
                }
            }
            Divider()
            Button(offline ? "Go online" : "Go offline") { Task { await model.setOffline(!offline) } }
            Button("Sync now") { Task { await model.syncNow() } }
            Divider()
            Button("Lock") { Task { await model.lock() } }
        } label: {
            Label(model.signedInName(persona), systemImage: "person.crop.circle")
                .font(MGFonts.sans(.body))
                .frame(minHeight: 44)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .accessibilityLabel(Text("Signed in as \(model.signedInName(persona))"))
        .accessibilityIdentifier("mg.0.persona-menu")
    }
}

extension Console {
    /// The console's sidebar symbol on the Mac. (The catalogue is MidgardKit's.)
    var symbol: String {
        switch id {
        case "midgard": return "square.grid.3x3"
        case "admin": return "person.badge.key"
        case "heimdall": return "map"
        case "forge": return "hammer"
        case "mimir": return "brain"
        case "bifrost": return "shippingbox"
        default: return "square"
        }
    }
}

/// Names a window's unlabelled root group for VoiceOver: the Your Data window's had no
/// description (the Mac audit's screen-reader check), as the console window's had before
/// `WindowSetup` named it.
struct WindowName: NSViewRepresentable {
    let label: String

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        let label = label
        DispatchQueue.main.async { Self.name(view.window, label) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { Self.name(view.window, label) }
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {}

    /// The shallowest group in the window's content (breadth first), if unlabelled.
    private static func name(_ window: NSWindow?, _ label: String) {
        guard let content = window?.contentView else { return }
        var level = [content]
        while !level.isEmpty {
            if let group = level.first(where: { $0.accessibilityRole() == .group }) {
                if (group.accessibilityLabel() ?? "").isEmpty { group.setAccessibilityLabel(label) }
                return
            }
            level = level.flatMap(\.subviews)
        }
    }
}
