import SwiftUI

@main
struct RiftdoorApp: App {
    @State private var model = Model()

    var body: some Scene {
        #if os(macOS)
        MenuBarExtra("Riftdoor", systemImage: model.tunnel == .on ? "door.left.hand.open" : "door.left.hand.closed") {
            MenuBar().environment(model)
        }
        Window("Riftdoor", id: "main") {
            Root().environment(model).frame(minWidth: 640, minHeight: 440)
        }
        .defaultSize(width: 760, height: 560)
        .defaultLaunchBehavior(model.signedIn ? .suppressed : .presented)
        #else
        WindowGroup { Root().environment(model) }
        #endif
    }
}

struct Root: View {
    @Environment(Model.self) private var model
    @Environment(\.scenePhase) private var phase

    var body: some View {
        Group {
            if model.signedIn { Home() } else { SignIn() }
        }
        .onChange(of: phase) {
            guard phase == .active else { return }
            model.look()
            Task { await model.vpn.reload() }
        }
    }
}

/// The door from riftdoor.com, open while the device is in its network.
struct Door: View {
    let open: Bool

    var body: some View {
        GeometryReader { g in
            let (w, h) = (g.size.width, g.size.height)
            ZStack {
                LinearGradient(colors: [Color(red: 1, green: 0.85, blue: 0.54), Color(red: 1, green: 0.54, blue: 0.3)], startPoint: .top, endPoint: .bottom)
                ZStack {
                    Color(red: 0.106, green: 0.153, blue: 0.2)
                    Circle().fill(Color(red: 0.49, green: 1, blue: 0.81)).frame(width: w * 0.12).offset(x: w * 0.34, y: h * 0.03)
                }
                .rotation3DEffect(.degrees(open ? -72 : 0), axis: (0, 1, 0), anchor: .leading, perspective: 0.5)
            }
            .clipShape(.rect(cornerRadius: w * 0.06))
            .overlay { RoundedRectangle(cornerRadius: w * 0.06).stroke(Color(red: 1, green: 0.71, blue: 0.4), lineWidth: max(1, w * 0.02)) }
            .shadow(color: .orange.opacity(open ? 0.6 : 0), radius: w * 0.2)
        }
        .aspectRatio(0.55, contentMode: .fit)
        .animation(.spring(duration: 0.8, bounce: 0.25), value: open)
        .accessibilityHidden(true)
    }
}

enum Links {
    static let site = URL(string: "https://riftdoor.com")!
    static let privacy = URL(string: "https://riftdoor.com/#privacy")!
    static let source = URL(string: "https://github.com/backmeupplz/riftdoor")!
}

func copy(_ text: String) {
    #if os(macOS)
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(text, forType: .string)
    #else
    UIPasteboard.general.string = text
    #endif
}

let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""

/// Opens an email to us, or puts our address on the clipboard where there's no mail app.
struct FeedbackButton: View {
    /// In words, where a toolbar would show the icon alone.
    var spelledOut = false
    @Environment(\.openURL) private var openURL
    @State private var copied = false

    static let address = "support@borodutch.com"

    static var mail: URL {
        let system = ProcessInfo.processInfo.operatingSystemVersionString
        #if os(macOS)
        let platform = "Mac"
        #else
        let platform = UIDevice.current.model
        #endif
        var url = URLComponents()
        (url.scheme, url.path) = ("mailto", address)
        url.queryItems = [
            URLQueryItem(name: "subject", value: "Riftdoor feedback (\(platform) \(version))"),
            URLQueryItem(name: "body", value: "\n\n\nRiftdoor \(version), \(platform), \(system)"),
        ]
        return url.url!
    }

    var body: some View {
        Button {
            openURL(Self.mail) { opened in
                guard !opened else { return }
                copy(Self.address)
                copied = true
            }
        } label: {
            if spelledOut { Text("Send Feedback…") } else { Label("Send Feedback…", systemImage: "bubble.left.and.text.bubble.right") }
        }
        .alert("No mail app opened", isPresented: $copied) {} message: {
            Text("Our address, \(Self.address), is on the clipboard.")
        }
    }
}
