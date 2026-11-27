@preconcurrency import MidgardCore
import SwiftUI

// The six consoles as their web consoles draw them, for a wide window: the Mac's, and the
// iPad's at regular width (owner decision 27 Nov 2026: iPad in 1.0). Moved here from the
// Mac app so both use them; the persona menu in each header is the app's own.

extension Console {
    /// The console's symbol in the wide consoles' navigation.
    var wideSymbol: String {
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

/// Signed in: each of the six consoles in its web console's own frame (`MidgardConsole`,
/// `AdminConsole`, `HeimdallConsole`, `ForgeConsole`, `MimirConsole`, `BifrostConsole`),
/// matched to the web suite (owner decision 22 Nov 2026): every screen is built, none is
/// a placeholder. [FR-C-1]
public struct WideConsoleShell: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @Binding var route: ConsoleRoute
    /// The signed-in persona's menu in each header: the Mac's persona menu, the iPad's
    /// session menu.
    let menu: AnyView

    public init(model: AppModel, persona: PersonaInfo, route: Binding<ConsoleRoute>, menu: AnyView) {
        self.model = model
        self.persona = persona
        self._route = route
        self.menu = menu
    }

    public var body: some View {
        if ConsoleCatalog.console(route).id == "heimdall" {
            HeimdallConsole(model: model, persona: persona, route: $route, menu: menu)
                .navigationTitle(ConsoleCatalog.console(route).name)
        } else if ConsoleCatalog.console(route).id == "midgard" {
            MidgardConsole(model: model, persona: persona, route: $route, menu: menu)
                .navigationTitle(ConsoleCatalog.console(route).name)
        } else if ConsoleCatalog.console(route).id == "admin" {
            AdminConsole(model: model, persona: persona, route: $route, menu: menu)
                .navigationTitle(ConsoleCatalog.console(route).name)
        } else if ConsoleCatalog.console(route).id == "forge" {
            ForgeConsole(model: model, persona: persona, route: $route, menu: menu)
                .navigationTitle(ConsoleCatalog.console(route).name)
        } else if ConsoleCatalog.console(route).id == "mimir" {
            MimirConsole(model: model, persona: persona, route: $route, menu: menu)
                .navigationTitle(ConsoleCatalog.console(route).name)
        } else {
            BifrostConsole(model: model, persona: persona, route: $route, menu: menu)
                .navigationTitle(ConsoleCatalog.console(route).name)
        }
    }
}

/// Heimdall as the web console draws it (`ConsoleShell` with `OperatingPictureScreen`):
/// the classification banner, the header (mark, context, seals, the persona menu), the
/// navigation (the six consoles, then Heimdall's PICTURE and DECIDE sections with their
/// counts, and on the Operating Picture its LAYERS switches), the picture and the
/// inspector, with the Alerts list in the header. Heimdall's other five screens
/// (`HeimdallScreen`: Entities, Feeds, Picture Sync, Workflows, Decision Lineage) fill
/// the main area with their own inspector, and their toolbar item sits in the header. In
/// the Maps edition the header also carries the picture's view switch, 2D / MAP / 3D
/// (the web's `ViewSwitch`): MAP and 3D come from the edition library
/// (`AppModel.pictureViews`) and replace the picture while chosen, sharing its layers,
/// selection and inspector; a release app has no provider. [FR-C-1] [FR-H-1] [FR-H-4]
/// [FR-H-5] [DD-7]
struct HeimdallConsole: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @Binding var route: ConsoleRoute
    let menu: AnyView
    @StateObject private var picture: HeimdallPictureModel
    @StateObject private var toolbar = HeimdallToolbar()
    /// The picture's view, kept for the window as the web keeps it for the browser.
    @SceneStorage("mg-heimdall-view") private var pictureView = HeimdallPictureView.reference.id

    init(model: AppModel, persona: PersonaInfo, route: Binding<ConsoleRoute>, menu: AnyView) {
        self.model = model
        self.persona = persona
        self._route = route
        self.menu = menu
        self._picture = StateObject(wrappedValue: HeimdallPictureModel(app: model))
    }

    private var isPicture: Bool { route.clamped.screen == 0 }
    private var views: HeimdallPictureViewsProvider? { isPicture ? model.pictureViews : nil }

    /// The edition's view chosen in the switch, when it is not the reference layout.
    private var chosenView: (HeimdallPictureViewsProvider, HeimdallPictureView)? {
        guard pictureView != HeimdallPictureView.reference.id, let views,
              let v = views.views.first(where: { $0.id == pictureView }) else { return nil }
        return (views, v)
    }
    private var heimdall: Console { ConsoleCatalog.console(route) }
    private var screen: String { ConsoleCatalog.screenName(route) }

    private func open(_ screen: String) {
        let index = heimdall.screens.firstIndex(of: screen) ?? 0
        route = ConsoleRoute(console: route.clamped.console, screen: index).clamped
    }

    var body: some View {
        HeimdallConsoleFrame(asideWidth: isPicture ? 360 : nil, context: HeimdallChrome.item(for: screen)?.context ?? "",
                             nav: { nav }, main: { main }, aside: { aside }, trailing: { trailing })
            .task(id: persona.id) { await picture.load() }
            // The user's feeds are read only while the picture is open.
            .task(id: isPicture) { if isPicture { await picture.followUserData() } }
    }

    /// The navigation: the consoles first, as a row of tiles (numbered from 1; the
    /// persona menu is 0), then Heimdall's sections in the web's order.
    private var sections: (WebSideNavSection, [WebSideNavSection]) {
        var number = 0
        func next() -> Int { number += 1; return number }
        let consoles = ConsoleCatalog.consoles.enumerated().map { index, console in
            WebSideNavItem(id: "console.\(console.slug)", label: "\(console.name) console", symbol: console.wideSymbol, badge: nil,
                           identifier: "mg.\(next()).console.\(console.slug)", selected: console.id == "heimdall",
                           action: { route.select(console: index) })
        }
        let consoleIndex = route.clamped.console
        let screens = HeimdallChrome.sections.map { section in
            WebSideNavSection(title: section.title, items: section.items.map { item in
                let index = heimdall.screens.firstIndex(of: item.screen) ?? 0
                return WebSideNavItem(id: item.id, label: item.label, symbol: item.symbol, badge: item.badge,
                                      identifier: "mg.\(next()).screen.\(ConsoleCatalog.slug(item.screen))",
                                      selected: route.clamped.screen == index,
                                      action: { route = ConsoleRoute(console: consoleIndex, screen: index).clamped })
            })
        }
        return (WebSideNavSection(title: "CONSOLES", items: consoles), screens)
    }

    private var nav: some View {
        let (rail, sections) = self.sections
        return WebSideNav(rail: rail, sections: sections, accent: .heimdall) {
            if isPicture { HeimdallLayersList(model: picture) }
        }
    }

    @ViewBuilder private var main: some View {
        if let pair = chosenView {
            let (provider, v) = pair
            ZStack(alignment: .bottomLeading) {
                provider.makeView(v, picture: picture, context: HeimdallPictureViewContext(offline: model.isOffline, compact: false))
                HeimdallStatsFooter(honesty: HeimdallStatsFooter.notRealPositions)
                    .padding(.horizontal, 12)
                    .padding(.bottom, 10)
            }
        } else if isPicture {
            HeimdallPictureCanvas(model: picture)
        } else {
            HeimdallScreen(app: model, persona: persona.id, screen: screen, compact: false, toolbar: toolbar) { open($0) }
        }
    }

    @ViewBuilder private var aside: some View {
        if isPicture {
            HeimdallInspector(model: picture)
                .accessibilityIdentifier("mg.detail.operating-picture")
        }
    }

    @ViewBuilder private var trailing: some View {
        if isPicture {
            HeimdallAlertsButton(model: picture)
        } else {
            HeimdallToolbarItem(screen: screen, toolbar: toolbar)
        }
        if let views { HeimdallViewSwitch(views: views.views, selection: $pictureView) }
        menu
    }
}

/// Midgard as the web console draws it (`ConsoleShell` with each of its eleven screens):
/// the classification banner, the header (mark, the screen's context, seals, the search
/// box that opens Data search for its text across every type, the persona menu), the
/// navigation (the six consoles as a row of tiles, then Midgard's FABRIC, GOVERNANCE and
/// PLATFORM sections in the web's order and words, and the `midgard status` footer where
/// the web screen has it), and the screen with its inspector. [FR-C-1] [DD-1] [DD-7]
struct MidgardConsole: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @Binding var route: ConsoleRoute
    let menu: AnyView
    /// What the screen was opened with ("Explore instances", "Open in Search-around",
    /// the header's search); cleared when the navigation opens a screen.
    @State private var link: MidgardLink?

    private var midgard: Console { ConsoleCatalog.console(route) }
    private var screen: String { ConsoleCatalog.screenName(route) }

    var body: some View {
        let item = MidgardChrome.item(for: screen)
        MidgardConsoleFrame(context: item?.context ?? "", seals: MidgardChrome.seals(live: model.userData.live)) {
            nav(footer: item?.statusFooter ?? false)
        } content: {
            MidgardScreen(app: model, persona: persona.id, screen: screen, compact: false, link: link) { screen, link in
                open(screen, link)
            }
        } trailing: {
            MidgardHeaderSearch { open("Data Search", .text($0)) }
            menu
        }
    }

    private func open(_ screen: String, _ link: MidgardLink?) {
        self.link = link
        let index = midgard.screens.firstIndex(of: screen) ?? 0
        route = ConsoleRoute(console: route.clamped.console, screen: index).clamped
    }

    /// The consoles first, as a row of tiles (numbered from 1; the persona menu is 0),
    /// then Midgard's sections in the web's order.
    private func nav(footer: Bool) -> some View {
        var number = 0
        func next() -> Int { number += 1; return number }
        let consoles = ConsoleCatalog.consoles.enumerated().map { index, console in
            WebSideNavItem(id: "console.\(console.slug)", label: "\(console.name) console", symbol: console.wideSymbol, badge: nil,
                           identifier: "mg.\(next()).console.\(console.slug)", selected: console.id == "midgard",
                           action: { route.select(console: index) })
        }
        let sections = MidgardChrome.sections.map { section in
            WebSideNavSection(title: section.title, items: section.items.map { item in
                WebSideNavItem(id: item.id, label: item.label, symbol: item.symbol, badge: nil,
                               identifier: "mg.\(next()).screen.\(ConsoleCatalog.slug(item.screen))",
                               selected: item.screen == screen,
                               action: { open(item.screen, nil) })
            })
        }
        return WebSideNav(rail: WebSideNavSection(title: "CONSOLES", items: consoles), sections: sections, accent: .midgard) {
            if footer { MidgardStatusFooter() }
        }
    }
}

/// Admin as the web console draws it (`ConsoleShell product="admin"` with each of its
/// eight screens): the management-zone banner, the header (the grey ADMIN mark, the
/// screen's context, seals, the screen's toolbar item, the search box that opens the
/// audit ledger searched for its text, the persona menu), the navigation (the six
/// consoles as a row of tiles, then Admin's OVERSEE, ADMINISTER, EMERGENCY and ASSIST
/// sections in the web's order, words and badges, and the `admin status` footer on
/// Overview), and the screen with its inspector. [FR-C-1] [FR-AD-1] [DD-7]
struct AdminConsole: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @Binding var route: ConsoleRoute
    let menu: AnyView
    /// What the screen was opened with (the header's search); cleared when the
    /// navigation opens a screen.
    @State private var link: MidgardLink?
    @StateObject private var toolbar = AdminToolbar()

    private var admin: Console { ConsoleCatalog.console(route) }
    private var screen: String { ConsoleCatalog.screenName(route) }

    var body: some View {
        WebConsoleFrame(banner: AdminChrome.banner, product: "Admin", accent: AdminChrome.accent, tile: AdminChrome.tile,
                        context: AdminChrome.item(for: screen)?.context ?? "", seals: AdminChrome.seals) {
            nav
        } content: {
            AdminScreen(app: model, persona: persona.id, screen: screen, compact: false, link: link, toolbar: toolbar) {
                open($0, $1)
            }
        } trailing: {
            AdminToolbarItem(screen: screen, toolbar: toolbar)
            AdminHeaderSearch { open("Ledger", .text($0)) }
            menu
        }
    }

    private func open(_ screen: String, _ link: MidgardLink?) {
        self.link = link
        let index = admin.screens.firstIndex(of: screen) ?? 0
        route = ConsoleRoute(console: route.clamped.console, screen: index).clamped
    }

    /// The consoles first, as a row of tiles (numbered from 1; the persona menu is 0),
    /// then Admin's sections in the web's order.
    private var nav: some View {
        var number = 0
        func next() -> Int { number += 1; return number }
        let consoles = ConsoleCatalog.consoles.enumerated().map { index, console in
            WebSideNavItem(id: "console.\(console.slug)", label: "\(console.name) console", symbol: console.wideSymbol, badge: nil,
                           identifier: "mg.\(next()).console.\(console.slug)", selected: console.id == "admin",
                           action: { route.select(console: index) })
        }
        let sections = AdminChrome.sections.map { section in
            WebSideNavSection(title: section.title, items: section.items.map { item in
                WebSideNavItem(id: item.id, label: item.label, symbol: item.symbol, badge: item.badge,
                               identifier: "mg.\(next()).screen.\(ConsoleCatalog.slug(item.screen))",
                               selected: item.screen == screen,
                               action: { open(item.screen, nil) })
            })
        }
        return WebSideNav(rail: WebSideNavSection(title: "CONSOLES", items: consoles), sections: sections,
                          accent: AdminChrome.accent) {
            if screen == "Overview" { AdminStatusFooter() }
        }
    }
}

/// Forge as the web console draws it (`ConsoleShell product="forge"` with each of its
/// seven screens): the RESTRICTED · DATA PLANE banner, the header (mark, the screen's
/// context, the seal, the screen's toolbar item, the persona menu), the navigation (the
/// six consoles as a row of tiles, then Forge's DATA OPS and FABRIC sections in the web's
/// order, words and badges), and the screen with its inspector. [FR-C-1] [FR-F-1] [DD-7]
struct ForgeConsole: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @Binding var route: ConsoleRoute
    let menu: AnyView
    @StateObject private var toolbar = ForgeToolbar()

    private var forge: Console { ConsoleCatalog.console(route) }
    private var screen: String { ConsoleCatalog.screenName(route) }

    var body: some View {
        let item = ForgeChrome.item(for: screen)
        let context = screen == "Pipeline Builder" ? toolbar.context ?? item?.context ?? "" : item?.context ?? ""
        WebConsoleFrame(banner: ForgeChrome.banner, product: "Forge", accent: ForgeChrome.accent,
                        context: context, seals: ForgeChrome.seals) {
            nav
        } content: {
            ForgeScreen(app: model, persona: persona.id, screen: screen, compact: false, toolbar: toolbar) { open($0) }
        } trailing: {
            ForgeToolbarItem(screen: screen, toolbar: toolbar)
            menu
        }
    }

    private func open(_ screen: String) {
        let index = forge.screens.firstIndex(of: screen) ?? 0
        route = ConsoleRoute(console: route.clamped.console, screen: index).clamped
    }

    /// The consoles first, as a row of tiles (numbered from 1; the persona menu is 0),
    /// then Forge's sections in the web's order.
    private var nav: some View {
        var number = 0
        func next() -> Int { number += 1; return number }
        let consoles = ConsoleCatalog.consoles.enumerated().map { index, console in
            WebSideNavItem(id: "console.\(console.slug)", label: "\(console.name) console", symbol: console.wideSymbol, badge: nil,
                           identifier: "mg.\(next()).console.\(console.slug)", selected: console.id == "forge",
                           action: { route.select(console: index) })
        }
        let sections = ForgeChrome.sections.map { section in
            WebSideNavSection(title: section.title, items: section.items.map { item in
                WebSideNavItem(id: item.id, label: item.label, symbol: item.symbol, badge: item.badge,
                               identifier: "mg.\(next()).screen.\(ConsoleCatalog.slug(item.screen))",
                               selected: item.screen == screen,
                               action: { open(item.screen) })
            })
        }
        return WebSideNav(rail: WebSideNavSection(title: "CONSOLES", items: consoles), sections: sections,
                          accent: ForgeChrome.accent) {
            EmptyView()
        }
    }
}

/// Mimir as the web console draws it (`ConsoleShell product="mimir"` with each of its
/// seven screens): the CONFIDENTIAL banner, the header (mark, the screen's context, the
/// two seals, the screen's toolbar item, the persona menu), the navigation (the six
/// consoles as a row of tiles, then Mimir's BUILD, GOVERN and SERVE sections in the web's
/// order, words and badges), and the screen with its inspector. [FR-C-1] [FR-MI-2] [DD-7]
struct MimirConsole: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @Binding var route: ConsoleRoute
    let menu: AnyView
    @StateObject private var toolbar = MimirToolbar()

    private var mimir: Console { ConsoleCatalog.console(route) }
    private var screen: String { ConsoleCatalog.screenName(route) }

    var body: some View {
        WebConsoleFrame(banner: MimirChrome.banner, product: "Mimir", accent: MimirChrome.accent,
                        context: MimirChrome.item(for: screen)?.context ?? "", seals: MimirChrome.seals) {
            nav
        } content: {
            MimirScreen(app: model, persona: persona.id, screen: screen, compact: false, toolbar: toolbar)
        } trailing: {
            MimirToolbarItem(screen: screen, toolbar: toolbar)
            menu
        }
    }

    private func open(_ screen: String) {
        let index = mimir.screens.firstIndex(of: screen) ?? 0
        route = ConsoleRoute(console: route.clamped.console, screen: index).clamped
    }

    /// The consoles first, as a row of tiles (numbered from 1; the persona menu is 0),
    /// then Mimir's sections in the web's order.
    private var nav: some View {
        var number = 0
        func next() -> Int { number += 1; return number }
        let consoles = ConsoleCatalog.consoles.enumerated().map { index, console in
            WebSideNavItem(id: "console.\(console.slug)", label: "\(console.name) console", symbol: console.wideSymbol, badge: nil,
                           identifier: "mg.\(next()).console.\(console.slug)", selected: console.id == "mimir",
                           action: { route.select(console: index) })
        }
        let sections = MimirChrome.sections.map { section in
            WebSideNavSection(title: section.title, items: section.items.map { item in
                WebSideNavItem(id: item.id, label: item.label, symbol: item.symbol, badge: item.badge,
                               identifier: "mg.\(next()).screen.\(ConsoleCatalog.slug(item.screen))",
                               selected: item.screen == screen,
                               action: { open(item.screen) })
            })
        }
        return WebSideNav(rail: WebSideNavSection(title: "CONSOLES", items: consoles), sections: sections,
                          accent: MimirChrome.accent) {
            EmptyView()
        }
    }
}

/// Bifrost as the web console draws it (`ConsoleShell product="bifrost"` with each of its
/// six screens): the INTERNAL · RELEASE CONTROL PLANE banner, the header (mark, the
/// screen's context, the ARTEFACTS ML-DSA seal, the screen's toolbar item, the persona
/// menu), the navigation (the six consoles as a row of tiles, then Bifrost's DELIVERY and
/// FLEET sections in the web's order, words and badges), and the screen with its
/// inspector. [FR-C-1] [FR-B-2] [DD-7]
struct BifrostConsole: View {
    @ObservedObject var model: AppModel
    let persona: PersonaInfo
    @Binding var route: ConsoleRoute
    let menu: AnyView
    @StateObject private var toolbar = BifrostToolbar()

    private var bifrost: Console { ConsoleCatalog.console(route) }
    private var screen: String { ConsoleCatalog.screenName(route) }

    var body: some View {
        WebConsoleFrame(banner: BifrostChrome.banner, product: "Bifrost", accent: BifrostChrome.accent,
                        context: BifrostChrome.item(for: screen)?.context ?? "", seals: BifrostChrome.seals) {
            nav
        } content: {
            BifrostScreen(app: model, persona: persona.id, screen: screen, compact: false, toolbar: toolbar)
        } trailing: {
            BifrostToolbarItem(screen: screen, toolbar: toolbar)
            menu
        }
    }

    private func open(_ screen: String) {
        let index = bifrost.screens.firstIndex(of: screen) ?? 0
        route = ConsoleRoute(console: route.clamped.console, screen: index).clamped
    }

    /// The consoles first, as a row of tiles (numbered from 1; the persona menu is 0),
    /// then Bifrost's sections in the web's order.
    private var nav: some View {
        var number = 0
        func next() -> Int { number += 1; return number }
        let consoles = ConsoleCatalog.consoles.enumerated().map { index, console in
            WebSideNavItem(id: "console.\(console.slug)", label: "\(console.name) console", symbol: console.wideSymbol, badge: nil,
                           identifier: "mg.\(next()).console.\(console.slug)", selected: console.id == "bifrost",
                           action: { route.select(console: index) })
        }
        let sections = BifrostChrome.sections.map { section in
            WebSideNavSection(title: section.title, items: section.items.map { item in
                WebSideNavItem(id: item.id, label: item.label, symbol: item.symbol, badge: item.badge,
                               identifier: "mg.\(next()).screen.\(ConsoleCatalog.slug(item.screen))",
                               selected: item.screen == screen,
                               action: { open(item.screen) })
            })
        }
        return WebSideNav(rail: WebSideNavSection(title: "CONSOLES", items: consoles), sections: sections,
                          accent: BifrostChrome.accent) {
            EmptyView()
        }
    }
}
