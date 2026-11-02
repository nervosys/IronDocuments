// SPDX-License-Identifier: AGPL-3.0-or-later
import UIKit

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    var window: UIWindow?

    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]?
    ) -> Bool {
        let window = UIWindow(frame: UIScreen.main.bounds)
        window.rootViewController = ViewController()
        window.makeKeyAndVisible()
        self.window = window
        return true
    }
    func applicationDidEnterBackground(_ application: UIApplication) {
        Reader.execute("checkpoint_recovery")
    }
    func applicationDidBecomeActive(_ application: UIApplication) {
        (window?.rootViewController as? ViewController)?.showRecoveryError()
    }
}
