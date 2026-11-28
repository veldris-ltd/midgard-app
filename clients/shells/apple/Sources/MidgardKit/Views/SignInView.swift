import MidgardCore
import SwiftUI

/// The first screen once the device is set up (owner decision 28 Nov 2026, as the web
/// console signs in): sign in to your Midgard server (address, username, password and,
/// if the account has one, an authenticator code), or explore the sample workspace (the
/// sample personas, `PersonaPickerView`).
///
/// Signing in to a server: the same sign-in as Your Data (`UserDataModel.connect`); only
/// when the server accepts it does the app open, under a sample persona for the consoles
/// the server does not serve (they say so), with Midgard's screens reading the server and
/// the persona chip naming its signed-in subject. A refusal stays on this screen with the
/// server's reason. The address and username are offered again next time; the password
/// is never kept. [FR-C-1] [FR-C-9] [RC-49] [AC-C-11]
public struct SignInView: View {
    @ObservedObject var model: AppModel
    @ObservedObject var data: UserDataModel
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var exploring = false
    @State private var address = ""
    @State private var username = ""
    @State private var password = ""
    @State private var code = ""
    @State private var signingIn = false
    @FocusState private var focus: Field?

    private enum Field { case address, username, password, code }

    public init(model: AppModel) {
        self.model = model
        data = model.userData
    }

    public var body: some View {
        if exploring {
            VStack(alignment: .leading, spacing: 0) {
                Button {
                    exploring = false
                } label: {
                    Label("Back to sign in", systemImage: "chevron.left")
                        .font(MGFonts.sans(.body))
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .foregroundStyle(MGStyle.accent)
                .padding(.horizontal, MGSpace.s5)
                .padding(.top, MGSpace.s3)
                .accessibilityIdentifier("mg.signin.back")
                PersonaPickerView(model: model)
            }
        } else {
            form
        }
    }

    private var form: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: MGSpace.s4) {
                VStack(alignment: .leading, spacing: MGSpace.s2) {
                    Text("Sign in").font(MGFonts.display(.title)).accessibilityAddTraits(.isHeader)
                    Text("Sign in to your organisation's Midgard server.")
                        .font(MGFonts.sans(.body)).foregroundStyle(MGStyle.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }
                field("Server address", text: $address, prompt: "https://midgard.example.org", id: "address", field: .address)
                field("Username", text: $username, prompt: "Username", id: "username", field: .username)
                VStack(alignment: .leading, spacing: MGSpace.s1) {
                    label("Password")
                    SecureField(text: $password, prompt: Text("Password").foregroundStyle(MGStyle.secondaryText)) {
                        Text("Password")
                    }
                    .modifier(FieldStyle())
                    .focused($focus, equals: .password)
                    .submitLabel(.next)
                    .onSubmit { focus = .code }
                    .accessibilityIdentifier("mg.signin.password")
                }
                field("Authenticator code (if your account has one)", text: $code, prompt: "123456", id: "code", field: .code)
                if case let .failed(why) = data.gatewayState, !signingIn {
                    Text(why)
                        .font(MGFonts.sans(.footnote))
                        .foregroundStyle(MGStyle.color((light: MGToken.ToneText.dangerLight, dark: MGToken.ToneText.dangerDark)))
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("mg.signin.error")
                }
                Button {
                    Task { await signIn() }
                } label: {
                    Text(signingIn ? "Signing in…" : "Sign in")
                        .font(MGFonts.sans(.body).weight(.semibold))
                        .frame(maxWidth: .infinity, minHeight: 44)
                }
                .buttonStyle(.borderedProminent)
                .disabled(signingIn || address.isEmpty || username.isEmpty || password.isEmpty)
                .accessibilityIdentifier("mg.signin.submit")
                Text("Your password is used only to sign in to your server and is never stored.")
                    .font(MGFonts.sans(.footnote)).foregroundStyle(MGStyle.secondaryText)
                    .fixedSize(horizontal: false, vertical: true)

                HStack(spacing: MGSpace.s3) {
                    Rectangle().fill(MGStyle.secondaryText.opacity(0.3)).frame(height: 1)
                    Text("or").font(MGFonts.sans(.footnote)).foregroundStyle(MGStyle.secondaryText)
                    Rectangle().fill(MGStyle.secondaryText.opacity(0.3)).frame(height: 1)
                }
                .accessibilityHidden(true)
                .padding(.vertical, MGSpace.s2)

                Button {
                    exploring = true
                } label: {
                    Text("Explore the sample workspace")
                        .font(MGFonts.sans(.body).weight(.semibold))
                        .frame(maxWidth: .infinity, minHeight: 44)
                }
                .buttonStyle(.bordered)
                .accessibilityHint(Text("Opens the built-in sample data, with sample people to sign in as"))
                .accessibilityIdentifier("mg.signin.sample")
                Text("No account needed: try every console with built-in sample data.")
                    .font(MGFonts.sans(.footnote)).foregroundStyle(MGStyle.secondaryText)
                    .fixedSize(horizontal: false, vertical: true)
                MessageView(message: model.message)
            }
            .padding(MGSpace.s5)
            .frame(maxWidth: 520, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .scrollBounceBehavior(.basedOnSize)
        .tint(MGStyle.accent)
        .onAppear {
            // The last server that signed in; else the app's default server
            // (`MidgardDefaultServer` in its Info.plist), pre-filled.
            if address.isEmpty { address = data.rememberedAddress }
            if address.isEmpty { address = Bundle.main.object(forInfoDictionaryKey: "MidgardDefaultServer") as? String ?? "" }
            if username.isEmpty { username = data.rememberedUsername }
        }
    }

    private func label(_ text: String) -> some View {
        Text(text).font(MGFonts.sans(.subheadline).weight(.medium)).foregroundStyle(MGStyle.text)
            .accessibilityHidden(true)
    }

    private func field(_ title: String, text: Binding<String>, prompt: String, id: String, field: Field) -> some View {
        VStack(alignment: .leading, spacing: MGSpace.s1) {
            label(title)
            TextField(text: text, prompt: Text(prompt).foregroundStyle(MGStyle.secondaryText)) { Text(title) }
                .modifier(FieldStyle())
                .autocorrectionDisabled()
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .keyboardType(field == .address ? .URL : (field == .code ? .numberPad : .default))
                .textContentType(field == .address ? .URL : (field == .username ? .username : (field == .code ? .oneTimeCode : nil)))
                #endif
                .focused($focus, equals: field)
                .submitLabel(.next)
                .onSubmit { focus = field == .address ? .username : (field == .username ? .password : nil) }
                .accessibilityLabel(Text(title))
                .accessibilityIdentifier("mg.signin.\(id)")
        }
    }

    /// Connect to the server; once it accepts, open the app under a sample persona for the
    /// consoles the server does not serve. The password is cleared either way.
    private func signIn() async {
        let (a, u, p, c) = (address.trimmingCharacters(in: .whitespaces), username, password, code)
        password = ""
        code = ""
        signingIn = true
        await data.connect(address: a, username: u, password: p, code: c)
        signingIn = false
        guard data.live != nil else { return }
        let persona = model.personas.first { $0.id == "k.osei" } ?? model.personas.first
        if let persona { await model.signIn(persona) }
        // The device's own sign-in (Face ID or the passcode) was refused: sign out of the
        // server too, so nothing stays signed in behind the sign-in screen.
        if !model.isUnlocked { await data.disconnect() }
    }
}

/// The sign-in fields' look: the token surface and text colours, at least 44 pt tall.
private struct FieldStyle: ViewModifier {
    func body(content: Content) -> some View {
        content
            .textFieldStyle(.plain)
            .font(MGFonts.sans(.body))
            .foregroundStyle(MGStyle.text)
            .padding(.horizontal, MGSpace.s3)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 10).fill(MGWeb.surfaceInset))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(MGStyle.secondaryText.opacity(0.35)))
    }
}
