#if os(macOS)
import ServiceManagement
import SwiftUI

struct MenuBar: View {
    @Environment(Model.self) private var model
    @Environment(\.openWindow) private var openWindow
    @State private var atLogin = SMAppService.mainApp.status == .enabled

    var body: some View {
        if model.signedIn {
            Toggle("Connected", isOn: Binding { model.vpn.on } set: { on in Task { await model.turn(on: on) } }).disabled(model.busy)
            switch model.tunnel {
            case .on: Text([model.account?.status?.name, model.account?.status?.ip].compactMap { $0 }.joined(separator: ", "))
            case .connecting: Text("Connecting…")
            case .off: EmptyView()
            }
            if let problem = model.problem { Text(problem) }
            ExitPicker()
            if model.account?.exit != nil { ExitNote() }
            Section("Devices") {
                ForEach(model.devices) { device in
                    Menu(device.online ? device.name : "\(device.name) (offline)") { CopyButtons(device: device) }
                }
            }
        }
        Section {
            Button(model.signedIn ? "Open Riftdoor" : "Log In…") {
                openWindow(id: "main")
                NSApp.activate()
            }
            FeedbackButton()
            Toggle("Open at Login", isOn: $atLogin)
                .onChange(of: atLogin) {
                    try? atLogin ? SMAppService.mainApp.register() : SMAppService.mainApp.unregister()
                    atLogin = SMAppService.mainApp.status == .enabled
                }
            // The system runs the tunnel, not this app.
            Button(model.vpn.on ? "Quit and Stay Connected" : "Quit Riftdoor") { NSApp.terminate(nil) }.keyboardShortcut("q")
        }
    }
}
#endif
