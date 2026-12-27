//! Which app a process works for, and names people know for the parts of macOS.
use crate::sys;

/// Who to show a process under.
#[derive(Clone, Debug, PartialEq)]
pub struct Owner {
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// The path of the app, for its icon.
    App(String),
    MacOs,
    /// Something else that runs outside any app.
    Other,
}

/// What a process runs.
pub struct Program {
    /// None when macOS won't say.
    pub path: Option<String>,
    pub name: String,
    pub owner: Owner,
}

/// `name` is used when macOS won't say which program it is.
pub fn find(pid: i32, name: &str) -> Program {
    let own = sys::program(pid);
    let starter = sys::responsible(pid).filter(|&p| p != pid).and_then(sys::program);
    // Lists cut long names short, the path has all of it.
    let name = own.as_deref().and_then(|p| p.rsplit('/').next()).unwrap_or(name).trim_start_matches("com.apple.").to_string();
    Program { owner: resolve(own.as_deref(), starter.as_deref(), &name), path: own, name }
}

/// macOS holds an app responsible for its helpers and for what runs in it, such as Safari for web
/// pages and Terminal for commands. Otherwise the app that the program sits in counts.
fn resolve(own: Option<&str>, starter: Option<&str>, program: &str) -> Owner {
    if let Some(path) = starter.and_then(app).or_else(|| own.and_then(app)) {
        let name = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".app");
        return Owner { name: name.into(), kind: Kind::App(path.into()) };
    }
    let system = ["/System/", "/usr/libexec/", "/usr/sbin/", "/usr/bin/", "/sbin/", "/bin/", "/Library/Apple/"];
    match known(program) {
        Some(name) => Owner { name: name.into(), kind: Kind::MacOs },
        None if own.is_some_and(|p| system.iter().any(|s| p.starts_with(s))) => Owner { name: program.into(), kind: Kind::MacOs },
        None => Owner { name: program.into(), kind: Kind::Other },
    }
}

/// The outermost app in a path, as an app's helpers can be apps inside it.
fn app(path: &str) -> Option<&str> {
    path.find(".app/").map(|end| &path[..end + 4])
}

fn known(program: &str) -> Option<&'static str> {
    Some(match program {
        "WindowServer" => "Screen drawing",
        "mds" | "mds_stores" | "mdworker" | "mdworker_shared" | "corespotlightd" => "Spotlight",
        "backupd" | "backupd-helper" => "Time Machine",
        "cloudd" | "bird" | "fileproviderd" => "iCloud",
        "coreaudiod" => "Sound",
        "bluetoothd" => "Bluetooth",
        "airportd" => "Wi-Fi",
        "apsd" => "Notifications",
        "nsurlsessiond" => "Background downloads",
        "softwareupdated" => "Software Update",
        "photoanalysisd" | "photolibraryd" => "Photos library",
        "XprotectService" | "syspolicyd" => "Security checks",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAFARI: &str = "/Applications/Safari.app/Contents/MacOS/Safari";

    fn is_app(o: &Owner, name: &str, path: &str) -> bool {
        o.name == name && o.kind == Kind::App(path.into())
    }

    #[test]
    fn helpers_count_for_their_app() {
        let web = "/System/Library/Frameworks/WebKit.framework/XPCServices/WebContent.xpc/Contents/MacOS/WebContent";
        assert!(is_app(&resolve(Some(web), Some(SAFARI), "WebContent"), "Safari", "/Applications/Safari.app"));
        assert!(is_app(&resolve(Some(SAFARI), None, "Safari"), "Safari", "/Applications/Safari.app"));
        let nested = "/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper";
        assert!(is_app(&resolve(Some(nested), None, "Slack Helper"), "Slack", "/Applications/Slack.app"));
        let terminal = "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal";
        assert_eq!(resolve(Some("/bin/zsh"), Some(terminal), "zsh").name, "Terminal");
    }

    #[test]
    fn the_rest_is_macos_or_stands_alone() {
        let of = |path: Option<&str>, name: &str| { let o = resolve(path, None, name); (o.name, o.kind) };
        assert_eq!(of(None, "mds_stores"), ("Spotlight".into(), Kind::MacOs));
        assert_eq!(of(Some("/usr/sbin/mDNSResponder"), "mDNSResponder"), ("mDNSResponder".into(), Kind::MacOs));
        assert_eq!(of(Some("/opt/homebrew/bin/redis-server"), "redis-server"), ("redis-server".into(), Kind::Other));
    }
}
