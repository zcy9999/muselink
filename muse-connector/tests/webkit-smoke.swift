import AppKit
// Build the frontend first, then run swift tests/webkit-smoke.swift "$PWD/dist".
// Uses a nonpersistent WKWebView without IPC, user data or network services.
import Foundation
import WebKit

_ = NSApplication.shared
NSApp.setActivationPolicy(.prohibited)
class Assets: NSObject, WKURLSchemeHandler {
  func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
    let url = task.request.url!
    let path = url.path == "/" ? "/index.html" : url.path
    guard !path.contains(".."),
      let bytes = try? Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1] + path))
    else {
      task.didFailWithError(URLError(.fileDoesNotExist))
      return
    }
    let mime =
      path.hasSuffix(".js") ? "text/javascript" : path.hasSuffix(".css") ? "text/css" : "text/html"
    task.didReceive(
      URLResponse(
        url: url, mimeType: mime, expectedContentLength: bytes.count, textEncodingName: "utf-8"))
    task.didReceive(bytes)
    task.didFinish()
  }
  func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {}
}
let cfg = WKWebViewConfiguration()
cfg.setURLSchemeHandler(Assets(), forURLScheme: "tauri")
cfg.websiteDataStore = .nonPersistent()
let view = WKWebView(frame: NSRect(x: 0, y: 0, width: 480, height: 400), configuration: cfg)
view.load(URLRequest(url: URL(string: "tauri://localhost/")!))
var tries = 0
func verify() {
  tries += 1
  view.evaluateJavaScript(
    "JSON.stringify([document.querySelector('#root').childElementCount,getComputedStyle(document.body).backgroundColor,document.body.innerText.slice(0,90)])"
  ) { value, error in
    if let s = value as? String, !s.hasPrefix("[0,"), s.contains("MuseLink"),
      s.contains("rgb(0, 0, 0)")
    {
      print(s)
      exit(0)
    }
    if tries >= 16 {
      print(value ?? "empty", error as Any)
      exit(1)
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.5, execute: verify)
  }
}
DispatchQueue.main.asyncAfter(deadline: .now() + 0.8, execute: verify)
RunLoop.main.run()
