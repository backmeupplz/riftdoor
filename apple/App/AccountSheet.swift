import SwiftUI

struct AccountSheet: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var loggingOut = false

    private var current: String { model.account?.name ?? "" }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    LabeledContent("Email", value: model.account?.email ?? "")
                    LabeledContent("Server", value: model.account?.server ?? "")
                }
                Section("This device's name") {
                    HStack {
                        TextField("Name", text: $name).labelsHidden().autocorrectionDisabled().onSubmit(rename)
                        Button("Rename", action: rename).buttonStyle(.borderless).disabled(name.isEmpty || name == current || model.busy)
                    }
                }
                if let problem = model.problem { Section { Problem(text: problem) } }
                Section {
                    Button("Log Out") { loggingOut = true }
                        .confirmationDialog("Log this device out?", isPresented: $loggingOut, titleVisibility: .visible) {
                            Button("Log Out", role: .destructive) { Task { await model.logOut() } }
                        } message: {
                            Text("It leaves your network, and its keys are deleted.")
                        }
                    NavigationLink("Delete Account…") { DeleteAccount() }.foregroundStyle(.red)
                }
                .disabled(model.busy)
                Section {
                    FeedbackButton()
                    Link("Privacy Policy", destination: Links.privacy)
                    Link("Source Code", destination: Links.source)
                    LabeledContent("Version", value: version)
                }
            }
            .formStyle(.grouped)
            .navigationTitle("Account")
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
        }
        #if os(macOS)
        .frame(width: 440, height: 480)
        #endif
        .onAppear { (name, model.problem) = (current, nil) }
        .onDisappear { if model.signedIn { model.problem = nil } } // or it says how logging out went
    }

    private func rename() { Task { await model.rename(name) } }
}

private struct DeleteAccount: View {
    @Environment(Model.self) private var model
    @State private var password = ""
    @State private var code = ""
    @State private var asked: CodeField.Kind?

    var body: some View {
        Form {
            Section {
                SecureField("Password", text: $password).textContentType(.password)
                if let asked { CodeField(kind: asked, code: $code) }
            } footer: {
                Text("This deletes the account from the server at once, and every device leaves the network. It can't be undone.")
            }
            Section {
                Button("Delete Account", role: .destructive) {
                    Task {
                        asked = await model.deleteAccount(password: password, code: code) ?? asked
                        code = "" // each works once
                    }
                }
                .disabled(password.isEmpty || (asked != nil && code.isEmpty) || model.busy)
            } footer: {
                if let problem = model.problem { Problem(text: problem) }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("Delete Account")
        .onAppear { model.problem = nil }
    }
}
