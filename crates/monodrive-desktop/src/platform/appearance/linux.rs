use super::Emitter;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use zbus::blocking::{Connection, Proxy, proxy::Builder};
use zbus::proxy::CacheProperties;
use zbus::zvariant::{OwnedValue, Value};

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS_IFACE: &str = "org.freedesktop.portal.Settings";
const APPEARANCE_NS: &str = "org.freedesktop.appearance";
const COLOR_SCHEME_KEY: &str = "color-scheme";

pub(crate) struct Watch {
    emitter: Arc<Emitter>,
    bus: Arc<Mutex<Option<Connection>>>,
    thread: Option<JoinHandle<()>>,
}

pub(crate) fn watch(changed: impl Fn(bool) + Send + Sync + 'static) -> io::Result<Watch> {
    let emitter = Arc::new(Emitter::new(changed));
    let bus = Arc::new(Mutex::new(None));
    let thread_emitter = Arc::clone(&emitter);
    let thread_bus = Arc::clone(&bus);
    let thread = thread::Builder::new()
        .name("appearance".into())
        .spawn(move || run(thread_emitter, thread_bus))?;
    Ok(Watch {
        emitter,
        bus,
        thread: Some(thread),
    })
}

impl Drop for Watch {
    fn drop(&mut self) {
        let bus = {
            let mut guard = self.bus.lock().unwrap_or_else(PoisonError::into_inner);
            self.emitter.stop();
            guard.take()
        };
        if let Some(bus) = bus {
            let _ = bus.close();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(emitter: Arc<Emitter>, slot: Arc<Mutex<Option<Connection>>>) {
    let Ok(bus) = Connection::session() else {
        return;
    };
    {
        let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if emitter.stopped() {
            drop(guard);
            let _ = bus.close();
            return;
        }
        *guard = Some(bus.clone());
    }
    listen(&bus, &emitter);
}

fn listen(bus: &Connection, emitter: &Emitter) {
    let Ok(proxy) = Builder::<Proxy<'_>>::new(bus)
        .destination(PORTAL_BUS)
        .and_then(|b| b.path(PORTAL_PATH))
        .and_then(|b| b.interface(SETTINGS_IFACE))
        .map(|b| b.cache_properties(CacheProperties::No))
        .and_then(|b| b.build())
    else {
        return;
    };

    // Subscribe before reading so a toggle during startup is never missed.
    let Ok(signals) = proxy.receive_signal_with_args(
        "SettingChanged",
        &[(0, APPEARANCE_NS), (1, COLOR_SCHEME_KEY)],
    ) else {
        return;
    };

    if let Some(light) = read_color_scheme(&proxy) {
        emitter.emit(light);
    }

    for signal in signals {
        if emitter.stopped() {
            break;
        }
        if let Some(light) = decode_signal(&signal) {
            emitter.emit(light);
        }
    }
}

fn read_color_scheme(proxy: &Proxy<'_>) -> Option<bool> {
    let reply = match proxy.call_method("ReadOne", &(APPEARANCE_NS, COLOR_SCHEME_KEY)) {
        Ok(reply) => reply,
        Err(zbus::Error::MethodError(name, ..))
            if name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod" =>
        {
            proxy
                .call_method("Read", &(APPEARANCE_NS, COLOR_SCHEME_KEY))
                .ok()?
        }
        Err(_) => return None,
    };
    let value: OwnedValue = reply.body().deserialize().ok()?;
    decode_color_scheme(&value)
}

fn decode_signal(signal: &zbus::Message) -> Option<bool> {
    let (namespace, key, value): (String, String, OwnedValue) = signal.body().deserialize().ok()?;
    if namespace != APPEARANCE_NS || key != COLOR_SCHEME_KEY {
        return None;
    }
    decode_color_scheme(&value)
}

fn decode_color_scheme(mut value: &Value<'_>) -> Option<bool> {
    while let Value::Value(inner) = value {
        value = inner;
    }
    match value {
        Value::U32(scheme) => Some(*scheme != 1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_single_and_double_wrapped_color_scheme_variants() {
        assert_eq!(decode_color_scheme(&Value::U32(0)), Some(true));
        assert_eq!(decode_color_scheme(&Value::U32(1)), Some(false));
        assert_eq!(decode_color_scheme(&Value::U32(2)), Some(true));
        assert_eq!(decode_color_scheme(&Value::U32(99)), Some(true));
        assert_eq!(
            decode_color_scheme(&Value::Value(Box::new(Value::U32(1)))),
            Some(false)
        );
        assert_eq!(
            decode_color_scheme(&Value::Value(Box::new(Value::U32(2)))),
            Some(true)
        );
        assert_eq!(decode_color_scheme(&Value::from("dark")), None);
    }

    #[test]
    fn decodes_setting_changed_signals_and_ignores_other_keys() {
        let dark = zbus::Message::signal(PORTAL_PATH, SETTINGS_IFACE, "SettingChanged")
            .unwrap()
            .build(&(APPEARANCE_NS, COLOR_SCHEME_KEY, Value::U32(1)))
            .unwrap();
        assert_eq!(decode_signal(&dark), Some(false));

        let light = zbus::Message::signal(PORTAL_PATH, SETTINGS_IFACE, "SettingChanged")
            .unwrap()
            .build(&(APPEARANCE_NS, COLOR_SCHEME_KEY, Value::U32(2)))
            .unwrap();
        assert_eq!(decode_signal(&light), Some(true));

        let unrelated = zbus::Message::signal(PORTAL_PATH, SETTINGS_IFACE, "SettingChanged")
            .unwrap()
            .build(&(APPEARANCE_NS, "contrast", Value::U32(1)))
            .unwrap();
        assert_eq!(decode_signal(&unrelated), None);
    }
}
