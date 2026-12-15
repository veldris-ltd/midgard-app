import MidgardCore
import MidgardKit
import SwiftUI

/// The app's root: the session's phases (enrol, sign in, locked, the consoles) under the
/// source banner, from MidgardKit's `SessionRootView`, over a status line that carries
/// the audit's hooks. It starts the model off the main thread, locks when the app goes
/// to the background, and covers the screen (`PrivacyCover`) while the app is in the
/// background, or inactive with a persona signed in, so the app switcher shows nothing.
/// The accent is MidgardKit's `MGStyle.accent`, design tokens that meet AA in both modes
/// (the system blue does not, on the sign-in screen's persona button).
/// [FR-C-1] [FR-C-9] [AC-C-11] [RC-49]
struct RootView: View {
    @ObservedObject var model: AppModel
    /// ⌘1…⌘6, from the app delegate's key commands.
    @ObservedObject var shortcuts: ConsoleShortcuts
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var systemReduceMotion
    @State private var started = false
    /// The console shown once signed in (1…6): kept here so the status line can say it.
    @State private var console = 1

    private var reducedMotion: Bool { MotionPolicy.reduced(system: systemReduceMotion) }

    /// Not while merely inactive and locked: Face ID's prompt makes the scene inactive,
    /// and covering the sign-in or lock screen then only made it flash. Nothing is
    /// shown there that the cover would hide.
    private var covered: Bool {
        switch scenePhase {
        case .background: return true
        case .inactive: return model.isUnlocked
        default: return false
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            SessionRootView(model: model, openYourData: { model.showingYourData = true }) { persona in
                ConsoleShell(model: model, persona: persona, selection: $console)
            }
            // The banner at the top of the screen, whatever the phase's content.
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            StatusLine(reduced: reducedMotion, console: model.isUnlocked ? console : nil)
        }
        .tint(MGStyle.accent)
        // Your Data: from the session menu or the sample-workspace invitation.
        .sheet(isPresented: $model.showingYourData) {
            NavigationStack {
                YourDataView(app: model, compact: true)
                    .navigationTitle("Your data")
                    .navigationBarTitleDisplayMode(.inline)
                    // "Done" in a row of its own above the content, not in the
                    // navigation bar: the bar caps its items' text size, which the
                    // Dynamic Type audit reported as "partially unsupported". [RC-49]
                    .safeAreaInset(edge: .top, spacing: 0) {
                        HStack {
                            Spacer()
                            Button { model.showingYourData = false } label: {
                                // The heading colour, as the bar drew it: in the tint the
                                // contrast audit failed it.
                                Text("Done").font(.body.weight(.semibold))
                                    .foregroundStyle(MGWeb.textHeading)
                                    .frame(minWidth: 44, minHeight: 44)
                            }
                            .accessibilityIdentifier("mg.yourdata.done")
                        }
                        .padding(.horizontal, 16)
                        .background(MGWeb.bgPage)
                    }
            }
        }
        .overlay {
            if covered { PrivacyCover() }
        }
        .transaction { transaction in
            if reducedMotion {
                transaction.animation = nil
                transaction.disablesAnimations = true
            }
        }
        .task {
            guard !started else { return }
            started = true
            await model.start(making: { try LaunchEnvironment.make() })
        }
        .mgOnChange(of: shortcuts.request) { _, request in
            if let request, model.isUnlocked { console = request.number }
        }
        // VoiceOver moving its focus is activity too: it is not a touch the window sees.
        .onReceive(NotificationCenter.default.publisher(for: UIAccessibility.elementFocusedNotification)) { _ in
            model.touch()
        }
        .mgOnChange(of: scenePhase) { _, phase in
            // Lock on leaving the app; only a signed-in session has anything to lock.
            guard phase == .background, model.isUnlocked else { return }
            // Saving and locking runs off the main thread: ask for the time to finish
            // it before the app is suspended.
            let task = BackgroundTask(name: "Lock Midgard")
            Task {
                await model.lock()
                task.end()
            }
        }
    }
}

/// Background execution time for one piece of work: begun on creation, ended by `end()`
/// or, if the system runs out of time first, by its expiration handler. Ends once.
@MainActor
final class BackgroundTask {
    private var id = UIBackgroundTaskIdentifier.invalid

    init(name: String) {
        id = UIApplication.shared.beginBackgroundTask(withName: name) { [self] in
            MainActor.assumeIsolated { end() }
        }
    }

    func end() {
        guard id != .invalid else { return }
        UIApplication.shared.endBackgroundTask(id)
        id = .invalid
    }
}

/// The status line at the bottom of the screen: which console is shown ("Console 1 of
/// 6: Midgard", `mg.console.selected` = 1…6, once signed in) and whether animations run
/// ("Animations off (Reduce Motion)", `mg.motion` = reduced/full, in every phase).
/// Visible text, as on the Mac, so VoiceOver and the contrast audit see what the UI
/// tests read (a hidden one-point marker failed the contrast audit). [RC-49] [AC-C-11]
struct StatusLine: View {
    let reduced: Bool
    let console: Int?
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // Dynamic Type at every size, uncapped (a capped line was the audit's "partially
        // unsupported" finding). At accessibility sizes the visible words are short
        // ("Heimdall · 3 of 6", "Motion on") and the two texts stack and wrap rather than
        // shrink or truncate; the spoken labels stay whole. A long press still shows the
        // large-content viewer.
        let large = typeSize.isAccessibilitySize
        // One line where both fit whole; else one above the other.
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .firstTextBaseline, spacing: MGSpace.s3) {
                consoleText(large: large).fixedSize()
                Spacer(minLength: MGSpace.s2)
                motionText(large: large).fixedSize()
            }
            VStack(alignment: .leading, spacing: 0) {
                consoleText(large: large)
                motionText(large: large)
            }
        }
        .accessibilityShowsLargeContentViewer()
        .font(MGFonts.sans(.caption))
        .foregroundStyle(Color.primary)
        .padding(.horizontal, MGSpace.s4)
        .padding(.vertical, MGSpace.s1)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(uiColor: .systemBackground))
        .overlay(alignment: .top) { Divider() }
    }

    @ViewBuilder
    private func consoleText(large: Bool) -> some View {
        if let console {
            let name = ConsoleCatalog.console(number: console).name
            let count = ConsoleCatalog.consoles.count
            let full = "Console \(console) of \(count): \(name)"
            Text(large ? "\(name) · \(console) of \(count)" : full)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityLabel(Text(full))
                .accessibilityValue(Text("\(console)"))
                .accessibilityIdentifier("mg.console.selected")
        }
    }

    private func motionText(large: Bool) -> some View {
        let full = reduced ? "Animations off (Reduce Motion)" : "Animations on"
        return Text(large ? (reduced ? "Motion off" : "Motion on") : full)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityLabel(Text(full))
            .accessibilityValue(Text(reduced ? "reduced" : "full"))
            .accessibilityIdentifier("mg.motion")
    }
}

extension Console {
    /// The console's symbol in the console bar and on its screens. (The catalogue is
    /// MidgardKit's.)
    var symbol: String {
        switch id {
        case "midgard": return "square.stack.3d.up"
        case "admin": return "gearshape.2"
        case "heimdall": return "scope"
        case "forge": return "hammer"
        case "mimir": return "brain"
        case "bifrost": return "shippingbox"
        default: return "square"
        }
    }
}

/// What the app switcher shows instead of the screen.
struct PrivacyCover: View {
    var body: some View {
        ZStack {
            Color(uiColor: .systemBackground)
            VStack(spacing: MGSpace.s3) {
                Image(systemName: "lock.fill").font(.largeTitle).accessibilityHidden(true)
                Text("Midgard").font(MGFonts.display(.title))
            }
        }
        .ignoresSafeArea()
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("mg.privacy")
    }
}

/// Signed in: the six consoles, in the order Midgard, Admin, Heimdall, Forge, Mimir,
/// Bifrost, switched by a bar of six at the bottom (⌘1…⌘6 on a hardware keyboard: the
/// app delegate's key commands).
/// Not a system `TabView`: an iPhone tab bar shows five, and the sixth console would go
/// under UIKit's More list, which wraps the console's own navigation stack in its own
/// (and whose rows did not respond in the simulator). Only the selected console is in
/// the view tree, so VoiceOver and the audit see one; each console's open screen and
/// search are kept here, so switching back returns to where it was.
struct ConsoleShell: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @Binding var selection: Int
    @State private var paths: [Int: [String]] = [:]
    @State private var queries: [Int: String] = [:]
    /// The wide layout's screen in each console (iPad).
    @State private var wideScreens: [Int: Int] = [:]
    @Environment(\.horizontalSizeClass) private var sizeClass

    private var console: Console { ConsoleCatalog.console(number: selection) }

    /// The route the wide layout shows: the selected console, at its last screen.
    private var wideRoute: Binding<ConsoleRoute> {
        Binding(get: { ConsoleRoute(console: selection - 1, screen: wideScreens[selection] ?? 0).clamped },
                set: { route in
                    let r = route.clamped
                    wideScreens[r.console + 1] = r.screen
                    selection = r.console + 1
                })
    }

    var body: some View {
        // iPad at regular width (full screen, or a wide split): each console in its web
        // console's frame, as on the Mac (MidgardKit's `WideConsoleShell`), its
        // navigation listing the consoles and screens. Compact width (iPhone, a narrow
        // iPad split or Slide Over): the list and the console bar below.
        if sizeClass == .regular {
            WideConsoleShell(model: model, persona: persona, route: wideRoute,
                             menu: AnyView(SessionMenu(model: model, persona: persona)))
        } else {
            compactBody
        }
    }

    private var compactBody: some View {
        // The bar under the console, not a bottom inset over it: under an inset the
        // console's scroll view ran on beneath the bar, and a row resting there (Midgard's
        // last, "SDK", under the 3D and maps editions' extra banner) was read against the
        // bar by the contrast audit. Here the list ends at the bar and scrolls clear of it.
        VStack(spacing: 0) {
            ConsoleTab(model: model, console: console, persona: persona,
                       path: Binding(get: { paths[console.number] ?? [] }, set: { paths[console.number] = $0 }),
                       query: Binding(get: { queries[console.number] ?? "" }, set: { queries[console.number] = $0 }))
                .id(console.number)
            ConsoleBar(selection: $selection)
        }
    }
}

/// A console's icon in the console bar: its line glyph from the design system (the
/// product site's icons: Heimdall a radar, Forge a hammer, Mimir a brain circuit, Bifrost
/// a rocket; Midgard its hexagon mark, Admin a gear), drawn in the text colour, about a
/// title's size and growing with the text size up to the bar's cap.
struct ConsoleIcon: View {
    let console: Console
    @ScaledMetric(relativeTo: .title3) private var size: CGFloat = 22

    var body: some View {
        Image("console-\(console.id)")
            .renderingMode(.template)
            .resizable()
            .scaledToFit()
            .frame(width: min(size, 30), height: min(size, 30))
    }
}

/// The six consoles' buttons. At accessibility text sizes the
/// names give way to the symbols (a long press shows the large-content viewer).
struct ConsoleBar: View {
    @Binding var selection: Int
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        HStack(spacing: 0) {
            ForEach(ConsoleCatalog.consoles) { console in
                let selected = console.number == selection
                Button {
                    selection = console.number
                } label: {
                    VStack(spacing: 2) {
                        // Capped like a system tab bar's: six symbols at accessibility
                        // sizes would not fit the screen's width.
                        // The console's own icon, as on midgard.veldris.io (the design
                        // system's line glyphs), single colour like the label.
                        ConsoleIcon(console: console)
                            .accessibilityHidden(true)
                        if !typeSize.isAccessibilitySize {
                            Text(console.name)
                                .font(MGFonts.sans(.caption2).weight(selected ? .semibold : .regular))
                                .lineLimit(1)
                                .minimumScaleFactor(0.6)
                        }
                    }
                    .foregroundStyle(Color.primary)
                    .frame(maxWidth: .infinity, minHeight: 48)
                    .background {
                        if selected {
                            RoundedRectangle(cornerRadius: 10).fill(Color(uiColor: .tertiarySystemFill))
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text(console.name))
                .accessibilityAddTraits(selected ? [.isSelected] : [])
                .accessibilityShowsLargeContentViewer {
                    Image("console-\(console.id)").renderingMode(.template)
                    Text(console.name)
                }
                .accessibilityIdentifier("mg.console.tab.\(console.slug)")
            }
        }
        // No vertical padding: the buttons are 48 pt tall already, and the list above
        // needs the room (see ConsoleTab).
        .padding(.horizontal, MGSpace.s2)
        .background(Color(uiColor: .systemBackground))
        .overlay(alignment: .top) { Divider() }
    }
}

/// One console: its screens, searchable, pull to refresh (sync now), each opening the
/// screen.
struct ConsoleTab: View {
    @ObservedObject var model: AppModel
    let console: Console
    let persona: PersonaInfo
    @Binding var path: [String]
    @Binding var query: String

    /// Midgard's screens in its web console's order (FABRIC, GOVERNANCE, PLATFORM),
    /// Admin's in its (OVERSEE, ADMINISTER, EMERGENCY, ASSIST), Heimdall's in its
    /// (PICTURE, DECIDE), Forge's in its (DATA OPS, FABRIC), Mimir's in its (BUILD, GOVERN,
    /// SERVE), Bifrost's in its (DELIVERY, FLEET).
    private var ordered: [String] {
        switch console.id {
        case "midgard": return MidgardChrome.sections.flatMap(\.items).map(\.screen)
        case "admin": return AdminChrome.screens
        case "heimdall": return HeimdallChrome.screens
        case "forge": return ForgeChrome.screens
        case "mimir": return MimirChrome.screens
        case "bifrost": return BifrostChrome.screens
        default: return console.screens
        }
    }

    private var screens: [String] {
        let q = query.trimmingCharacters(in: .whitespaces)
        return q.isEmpty ? ordered : ordered.filter { $0.localizedCaseInsensitiveContains(q) || label($0).localizedCaseInsensitiveContains(q) }
    }

    /// A screen's name in the list: Midgard's and Admin's web navigation label
    /// ("Object types", "Identity & roles").
    private func label(_ screen: String) -> String { screenLabel(console, screen) }

    var body: some View {
        NavigationStack(path: $path) {
            // A scroll view of plain buttons, not a List of NavigationLinks. (A List's rows
            // once ignored taps under a tap gesture on the signed-in screen; that gesture
            // is gone, see MidgardKit's IdleTouchWatcher.) The rows stay buttons because
            // the accessibility audits were measured on them: their identifiers, 44 pt
            // height and token colours are set here, where a List's are the system's.
            ScrollView {
                LazyVStack(spacing: 0) {
                    // A field 44 pt tall with a small gap above and below: with the
                    // 3D and maps editions' extra banner Midgard's eleven screens still
                    // fit above the console bar on an iPhone 17 at the default text size
                    // (a row resting half under the bar or cut by the list's edge fails
                    // the contrast audit).
                    ScreenSearchField(console: console, query: $query)
                        .padding(.horizontal, MGSpace.s4)
                        .padding(.vertical, MGSpace.s1)
                    // mg.0 is the session menu above the list; the rows follow in order.
                    ForEach(Array(screens.enumerated()), id: \.element) { index, screen in
                        Button {
                            path.append(screen)
                        } label: {
                            HStack {
                                Text(label(screen)).font(MGFonts.sans(.body)).multilineTextAlignment(.leading)
                                Spacer(minLength: MGSpace.s2)
                                Image(systemName: "chevron.right").font(.footnote.weight(.semibold))
                                    .accessibilityHidden(true)
                            }
                            .foregroundStyle(Color.primary)
                            .padding(.horizontal, MGSpace.s4)
                            .padding(.vertical, MGSpace.s3)
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(Text(label(screen)))
                        .accessibilityHint(Text("Opens the screen"))
                        .accessibilityIdentifier("mg.\(index + 1).\(console.slug).\(ConsoleCatalog.slug(screen))")
                        Divider().padding(.leading, MGSpace.s4)
                    }
                }
            }
            .overlay {
                if screens.isEmpty {
                    NoSearchResults(query: query)
                }
            }
            .navigationTitle(console.name)
            // Inline: a large title leaves Midgard's eleventh screen cut by the console bar
            // on an iPhone 17, and a row cut by an edge fails the contrast audit.
            .navigationBarTitleDisplayMode(.inline)
            .navigationDestination(for: String.self) { element in
                let (screen, link) = MidgardLink.decode(element)
                ConsoleScreen(model: model, console: console, screen: screen, persona: persona, link: link) { next, link in
                    path.append(link?.encoded(for: next) ?? next)
                }
            }
            .refreshable { await model.syncNow() }
            // Typing is activity: a hardware keyboard's keys are not touches.
            .mgOnChange(of: query) { model.touch() }
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) { SessionMenu(model: model, persona: persona) }
            }
        }
    }
}

/// "No results" for a screen search: the system's view on iOS 17 and later, the same
/// words and symbol on iOS 16.
struct NoSearchResults: View {
    let query: String

    var body: some View {
        if #available(iOS 17.0, *) {
            ContentUnavailableView.search(text: query)
        } else {
            VStack(spacing: MGSpace.s2) {
                Image(systemName: "magnifyingglass").font(.largeTitle).foregroundColor(MGStyle.secondaryText)
                    .accessibilityHidden(true)
                Text("No Results for \u{201C}\(query)\u{201D}").font(MGFonts.sans(.title3).weight(.semibold))
                Text("Check the spelling or try a new search.").font(MGFonts.sans(.subheadline))
                    .foregroundColor(MGStyle.secondaryText)
            }
            .multilineTextAlignment(.center)
            .padding()
            .accessibilityElement(children: .combine)
        }
    }
}

/// The search over a console's screens, at the top of its list. Not `.searchable`: the
/// system search bar's grey placeholder fails the contrast audit and its field clips at
/// accessibility text sizes. This one uses the app's fonts, a short prompt lettered in
/// the secondary text token, and a field at least 44 pt tall (its own frame is the hit
/// region the audit measures, not the capsule around it).
struct ScreenSearchField: View {
    let console: Console
    @Binding var query: String
    @FocusState private var focused: Bool

    var body: some View {
        HStack(spacing: MGSpace.s2) {
            Image(systemName: "magnifyingglass").accessibilityHidden(true)
            TextField(text: $query, prompt: Text("Search").foregroundColor(MGStyle.secondaryText)) {
                Text("Search \(console.name) screens")
            }
            .font(MGFonts.sans(.body))
            .frame(minHeight: 44)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .submitLabel(.search)
            .focused($focused)
            // Search puts the keyboard away: at accessibility text sizes the keyboard
            // leaves the list no room above the console bar.
            .onSubmit { focused = false }
            .accessibilityLabel(Text("Search \(console.name) screens"))
            .accessibilityIdentifier("mg.search.\(console.slug)")
            if !query.isEmpty {
                Button {
                    query = ""
                } label: {
                    Image(systemName: "xmark.circle.fill").frame(minWidth: 44, minHeight: 44)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text("Clear search"))
                .accessibilityIdentifier("mg.search.clear")
            }
        }
        .foregroundStyle(Color.primary)
        .padding(.horizontal, MGSpace.s3)
        .background(RoundedRectangle(cornerRadius: 12).fill(Color(uiColor: .secondarySystemBackground)))
        .contentShape(Rectangle())
        .onTapGesture { focused = true }
    }
}

/// One of a console's screens, matched to its web console (owner decision 22 Nov 2026),
/// compact: Midgard's (`MidgardScreen`), Admin's (`AdminScreen`), Heimdall's
/// (`HeimdallScreen`; the Operating Picture first and the inspector as a sheet,
/// `HeimdallOperatingPictureCompact`), Forge's, Mimir's and Bifrost's, each with the
/// inspector in a sheet and the screen's toolbar item in its header. No screen is a
/// placeholder. In the Maps edition the Operating Picture also has the view switch, 2D / MAP / 3D, in the
/// navigation bar: MAP and 3D come from the edition library (`AppModel.pictureViews`, the
/// link-time edition provider) and show in the picture's place; a release app has no
/// provider. [FR-C-1] [FR-H-1] [FR-H-4] [FR-H-5]
struct ConsoleScreen: View {
    @ObservedObject var model: AppModel
    let console: Console
    let screen: String
    let persona: PersonaInfo
    /// What a Midgard screen was opened with (another screen's link).
    var link: MidgardLink? = nil
    /// Opens another screen of the console (Midgard's links).
    var open: (String, MidgardLink?) -> Void = { _, _ in }
    /// The picture's view, kept for the scene as the web keeps it for the browser.
    @SceneStorage("mg-heimdall-view") private var pictureView = HeimdallPictureView.reference.id

    private var isOperatingPicture: Bool { console.id == "heimdall" && screen == console.screens.first }

    /// The view switch, on Heimdall's first screen only, when this app has further views.
    private var views: HeimdallPictureViewsProvider? { isOperatingPicture ? model.pictureViews : nil }

    var body: some View {
        content
            .navigationTitle(screenLabel(console, screen))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) { SessionMenu(model: model, persona: persona) }
            }
            .modifier(PictureViewSwitch(views: views, selection: $pictureView))
    }

    @ViewBuilder private var content: some View {
        if isOperatingPicture {
            HeimdallOperatingPictureCompact(app: model, personaId: persona.id, view: $pictureView)
        } else if console.id == "midgard" {
            MidgardScreen(app: model, persona: persona.id, screen: screen, compact: true, link: link, open: open)
        } else if console.id == "admin" {
            AdminScreen(app: model, persona: persona.id, screen: screen, compact: true, link: link, open: open)
        } else if console.id == "heimdall" {
            HeimdallScreen(app: model, persona: persona.id, screen: screen, compact: true) { open($0, nil) }
        } else if console.id == "forge" {
            ForgeScreen(app: model, persona: persona.id, screen: screen, compact: true) { open($0, nil) }
        } else if console.id == "mimir" {
            MimirScreen(app: model, persona: persona.id, screen: screen, compact: true)
        } else {
            BifrostScreen(app: model, persona: persona.id, screen: screen, compact: true)
        }
    }
}

/// A screen's name in the list and its navigation bar: its console's web navigation
/// label ("Object types", "Identity & roles", "Action workflows", "Pipelines", "Agents",
/// "Rollback centre").
func screenLabel(_ console: Console, _ screen: String) -> String {
    switch console.id {
    case "midgard": return MidgardChrome.item(for: screen)?.label ?? screen
    case "admin": return AdminChrome.item(for: screen)?.label ?? screen
    case "heimdall": return HeimdallChrome.item(for: screen)?.label ?? screen
    case "forge": return ForgeChrome.item(for: screen)?.label ?? screen
    case "mimir": return MimirChrome.item(for: screen)?.label ?? screen
    case "bifrost": return BifrostChrome.item(for: screen)?.label ?? screen
    default: return screen
    }
}

/// With an edition provider's further views: the picture's view switch, 2D / MAP / 3D,
/// in the navigation bar's middle (each button 44 pt). Not a row above the screen: that
/// took the room the Operating Picture's lowest track label (E-1108) needs above the
/// console bar on an iPhone 17. Without one (every release app): the screen as it is.
struct PictureViewSwitch: ViewModifier {
    let views: HeimdallPictureViewsProvider?
    @Binding var selection: String
    @Environment(\.dynamicTypeSize) private var typeSize

    func body(content: Content) -> some View {
        if let views {
            if typeSize.isAccessibilitySize {
                // At accessibility text sizes the switch is a row of its own above the
                // screen: in the navigation bar its labels would be cut.
                content.safeAreaInset(edge: .top, spacing: 0) {
                    HeimdallViewSwitch(views: views.views, selection: $selection)
                        .padding(.vertical, 4)
                        .frame(maxWidth: .infinity)
                        .background(MGWeb.bgPage)
                }
            } else {
                content
                    .toolbar {
                        ToolbarItem(placement: .principal) { HeimdallViewSwitch(views: views.views, selection: $selection) }
                    }
            }
        } else {
            content
        }
    }
}

/// The session menu: who is signed in (and switching persona), sync now, offline, lock;
/// in the 3D and maps editions only, About, from the edition provider (`AppModel.about`).
/// The release app has no provider, so its menu is unchanged.
struct SessionMenu: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @State private var showingAbout = false

    var body: some View {
        let offline = model.isOffline
        Menu {
            if let live = model.userData.live {
                Section("Signed in to \(live.host) as \(live.subject)") {}
            }
            Section(model.userData.live == nil ? "Signed in as \(persona.display)"
                                               : "Sample persona (the screens not served live)") {
                ForEach(model.personas, id: \.id) { other in
                    Button {
                        Task { await model.switchPersona(other) }
                    } label: {
                        if other.id == persona.id {
                            Label(other.display, systemImage: "checkmark")
                        } else {
                            Text(other.display)
                        }
                    }
                    .disabled(other.id == persona.id)
                }
            }
            Button {
                Task { await model.syncNow() }
            } label: {
                Label("Sync now", systemImage: "arrow.triangle.2.circlepath")
            }
            .accessibilityIdentifier("mg.session.sync")
            Button {
                Task { await model.setOffline(!offline) }
            } label: {
                Label(offline ? "Go online" : "Go offline", systemImage: offline ? "wifi" : "wifi.slash")
            }
            .accessibilityIdentifier("mg.session.offline")
            Button {
                model.showingYourData = true
            } label: {
                Label("Your data", systemImage: "tray.and.arrow.down")
            }
            .accessibilityIdentifier("mg.session.yourdata")
            Button {
                Task { await model.lock() }
            } label: {
                Label("Lock", systemImage: "lock")
            }
            .accessibilityIdentifier("mg.session.lock")
            if model.about != nil {
                Button {
                    showingAbout = true
                } label: {
                    Label("About", systemImage: "info.circle")
                }
                .accessibilityIdentifier("mg.session.about")
            }
        } label: {
            Label("Session", systemImage: "person.crop.circle")
                .frame(minWidth: 44, minHeight: 44)
        }
        .accessibilityLabel(Text("Session: \(model.signedInName(persona))"))
        .accessibilityIdentifier("mg.0.session-menu")
        .modifier(AboutSheet(about: model.about, showing: $showingAbout))
    }
}

/// With an edition provider's About: the sheet the session menu opens. Without one
/// (every release app): nothing.
struct AboutSheet: ViewModifier {
    let about: AnyView?
    @Binding var showing: Bool

    func body(content: Content) -> some View {
        if let about {
            content.sheet(isPresented: $showing) {
                NavigationStack {
                    about
                        .frame(maxHeight: .infinity, alignment: .top)
                        .toolbar {
                            ToolbarItem(placement: .confirmationAction) {
                                Button("Done") { showing = false }
                                    .accessibilityIdentifier("mg.about.done")
                            }
                        }
                }
            }
        } else {
            content
        }
    }
}
