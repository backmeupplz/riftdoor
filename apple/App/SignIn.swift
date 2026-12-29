import SwiftUI

struct SignIn: View {
    @Environment(Model.self) private var model
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var width
    #endif

    var body: some View {
        NavigationStack {
            content.toolbar { ToolbarItem { FeedbackButton(spelledOut: true) } }
        }
    }

    @ViewBuilder private var content: some View {
        #if os(iOS)
        // One form for both, or what's typed in is lost when an iPhone Duo unfolds or an iPad's window changes size.
        HStack(spacing: 0) {
            if width == .regular { Welcome(large: true) }
            SignInForm(welcome: width != .regular).frame(maxWidth: width == .regular ? 520 : .infinity)
        }
        .background(Color(.systemGroupedBackground))
        #else
        HStack(spacing: 0) {
            Welcome(large: true)
            SignInForm(welcome: false).frame(width: 400)
        }
        #endif
    }
}

private struct Welcome: View {
    let large: Bool

    var body: some View {
        if large {
            ViewThatFits(in: .vertical) {
                content
                ScrollView { content }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            content
        }
    }

    private var content: some View {
        VStack(spacing: large ? 28 : 14) {
            Door(open: true).frame(height: large ? 180 : 96)
            Text("One private network for all your devices").font(large ? .largeTitle : .title2).bold()
            Text("Reach your computers and servers from anywhere, as if they stood next to you.").foregroundStyle(.secondary)
        }
        .multilineTextAlignment(.center)
        .padding(large ? 40 : 8)
        .frame(maxWidth: 460)
        .frame(maxWidth: .infinity)
    }
}

private struct SignInForm: View {
    @Environment(Model.self) private var model
    let welcome: Bool
    @State private var new = true
    @State private var email = ""
    @State private var password = ""
    @State private var again = ""
    @State private var code = ""
    @State private var asked: CodeField.Kind?
    @State private var name = Self.deviceName
    @State private var ownServer = false
    @State private var server = ""

    private static var deviceName: String {
        #if os(macOS)
        Host.current().localizedName ?? "Mac"
        #else
        UIDevice.current.name
        #endif
    }

    private var ready: Bool {
        !model.busy && email.contains("@") && !password.isEmpty && !name.isEmpty && (!new || password == again) && (!ownServer || !server.isEmpty)
            && (asked == nil || !code.isEmpty)
    }

    var body: some View {
        Form {
            if welcome {
                Section { Welcome(large: false) }.listRowBackground(Color.clear)
            }
            Section {
                Picker("Account", selection: $new) {
                    Text("Create Account").tag(true)
                    Text("Log In").tag(false)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                TextField("Email", text: $email)
                    .textContentType(.username)
                    #if os(iOS)
                    .keyboardType(.emailAddress)
                    .textInputAutocapitalization(.never)
                    #endif
                    .autocorrectionDisabled()
                SecureField("Password", text: $password).textContentType(new ? .newPassword : .password)
                if new { SecureField("Password again", text: $again).textContentType(.newPassword) }
                if let asked { CodeField(kind: asked, code: $code) }
                if asked == .mail { Button("Send Another Code") {
                        code = ""
                        submit()
                    }
                    .disabled(model.busy) }
            } footer: {
                if asked == .mail {
                    Text("We mailed a code to \(email), to confirm that it's yours. Look in the spam folder too.")
                } else if new, !again.isEmpty, password != again {
                    Text("The two passwords differ.").foregroundStyle(.red)
                } else if new {
                    Text("Use at least 12 characters, and keep the password somewhere safe. It unlocks your network, so nobody can reset it, not even us.")
                }
            }
            Section {
                TextField("Name", text: $name).autocorrectionDisabled()
            } header: {
                Text("This device's name")
            }
            Section {
                Toggle("Use my own server", isOn: $ownServer)
                if ownServer {
                    TextField("Address", text: $server, prompt: Text(verbatim: "https://vpn.example.com"))
                        #if os(iOS)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        #endif
                        .autocorrectionDisabled()
                }
            }
            Section {
                Button(action: submit) {
                    HStack {
                        Text(new ? "Create Account" : "Log In").bold()
                        if model.busy { ProgressView().controlSize(.small) }
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .tint(Color(red: 0.66, green: 0.31, blue: 0.04)) // the accent color is too light for white text in dark mode
                .controlSize(.large)
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("submit")
                .disabled(!ready)
                .listRowInsets(EdgeInsets())
                .listRowBackground(Color.clear)
            } footer: {
                VStack(alignment: .leading, spacing: 12) {
                    if let problem = model.problem { Problem(text: problem) }
                    Text("The server keeps your email address and a list of your devices, whose names it can't read. While you're connected it sees your IP address and which of your devices talk to each other, but not what they say. Riftdoor Cloud uses this only to run your network, and never sells it. [Privacy policy](\(Links.privacy.absoluteString))")
                }
                .padding(.top, 8)
            }
        }
        .formStyle(.grouped)
        .onChange(of: new) { (model.problem, asked, code) = (nil, nil, "") }
        .onChange(of: [email, password, ownServer ? server : ""]) { (asked, code) = (nil, "") } // a code is for all three
    }

    private func submit() {
        Task {
            let answer = await model.signIn(new: new, email: email, password: password, code: code, name: name, server: ownServer ? server : "")
            asked = answer ?? asked
            if answer != nil || asked == .authenticator { code = "" } // a mailed one is still good if the server never got it
            if model.signedIn { await model.turn(on: true) }
        }
    }
}

struct CodeField: View {
    /// As riftdoor.h calls them.
    enum Kind: String { case authenticator = "need_code", mail = "confirm" }

    let kind: Kind
    @Binding var code: String
    @FocusState private var focused: Bool

    var body: some View {
        TextField("Code", text: $code, prompt: Text(kind == .mail ? "Code from the mail" : "Code from your authenticator app"))
            .textContentType(.oneTimeCode)
            #if os(iOS)
            .keyboardType(kind == .mail ? .asciiCapable : .numberPad)
            .textInputAutocapitalization(.never)
            #endif
            .focused($focused)
            .onAppear { focused = true }
    }
}

struct Problem: View {
    let text: String

    var body: some View {
        Label(text, systemImage: "exclamationmark.triangle.fill").foregroundStyle(.red).textSelection(.enabled)
    }
}
