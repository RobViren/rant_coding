//! JNI surface for the Android app (class app.soapbox.Proto). Kotlin owns the WebSocket; this owns Noise and
//! framing. Messages cross as serde JSON of ClientMsg and ServerMsg, with the one large byte field (turn pcm,
//! reply pcm, file data) passed beside the JSON as a byte array instead of a JSON number list.

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JObject, JObjectArray, JString};
use jni::sys::jlong;
use jni::{Env, EnvUnowned};
use serde_json::{Value, json};
use soapbox_proto::{Channel, ClientMsg, Initiator, Keypair, Pairing, ServerMsg, hex, unhex};
use std::io;

pub struct Conn {
    init: Option<Initiator>,
    hello: Vec<u8>,
    ch: Option<Channel>,
}

fn bad(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

fn key(s: &str) -> io::Result<[u8; 32]> {
    unhex(s).ok_or_else(|| bad("bad key hex"))
}

pub fn keygen() -> io::Result<String> {
    Ok(hex(&Keypair::generate()?.private))
}

pub fn public_key(private: &str) -> io::Result<String> {
    Ok(hex(&Keypair::from_private(key(private)?)?.public))
}

pub fn pairing(link: &str) -> Option<String> {
    let p = Pairing::parse(link.trim())?;
    Some(json!({"url": p.url, "key": hex(&p.key), "secret": hex(&p.secret)}).to_string())
}

impl Conn {
    pub fn start(private: &str, server: &str, secret: Option<&str>) -> io::Result<Conn> {
        let secret = secret.map(key).transpose()?;
        let (init, hello) = Initiator::start(&Keypair::from_private(key(private)?)?, &key(server)?, secret.as_ref())?;
        Ok(Conn { init: Some(init), hello, ch: None })
    }

    pub fn finish(&mut self, frame: &[u8]) -> io::Result<()> {
        let init = self.init.take().ok_or_else(|| bad("handshake already done"))?;
        self.ch = Some(init.finish(frame)?);
        Ok(())
    }

    fn ch(&mut self) -> io::Result<&mut Channel> {
        self.ch.as_mut().ok_or_else(|| bad("handshake not done"))
    }

    pub fn seal(&mut self, msg: &str, blob: Option<Vec<u8>>) -> io::Result<Vec<Vec<u8>>> {
        let mut v: Value = serde_json::from_str(msg)?;
        if let Some(b) = blob
            && let Some(Value::Object(fields)) = v.as_object_mut().and_then(|o| o.values_mut().next())
        {
            fields.insert("pcm".into(), b.into());
        }
        let msg: ClientMsg = serde_json::from_value(v)?;
        self.ch()?.seal(&msg)
    }

    pub fn open(&mut self, frame: &[u8]) -> io::Result<Option<(String, Option<Vec<u8>>)>> {
        let Some(mut msg) = self.ch()?.open::<ServerMsg>(frame)? else { return Ok(None) };
        let blob = match &mut msg {
            ServerMsg::ReplyAudio { pcm, .. } => Some(std::mem::take(pcm)),
            ServerMsg::FileData { data, .. } => Some(std::mem::take(data)),
            _ => None,
        };
        Ok(Some((serde_json::to_string(&msg)?, blob)))
    }
}

fn conn<'a>(h: jlong) -> &'a mut Conn {
    unsafe { &mut *(h as *mut Conn) }
}

fn string(env: &Env, s: &JString) -> jni::errors::Result<String> {
    s.try_to_string(env)
}

fn io_err(e: io::Error) -> jni::errors::Error {
    jni::errors::Error::ParseFailed(e.to_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_soapbox_Proto_keygen<'l>(mut env: EnvUnowned<'l>, _: JClass<'l>) -> JString<'l> {
    env.with_env(|env| JString::from_str(env, keygen().map_err(io_err)?)).resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_soapbox_Proto_publicKey<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    private: JString<'l>,
) -> JString<'l> {
    env.with_env(|env| {
        let k = public_key(&string(env, &private)?).map_err(io_err)?;
        JString::from_str(env, k)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_soapbox_Proto_pairing<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    link: JString<'l>,
) -> JString<'l> {
    env.with_env(|env| match pairing(&string(env, &link)?) {
        Some(p) => JString::from_str(env, p),
        None => Ok(JString::null()),
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_soapbox_Proto_start<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    private: JString<'l>,
    server: JString<'l>,
    secret: JString<'l>,
) -> jlong {
    env.with_env(|env| {
        let secret = if secret.is_null() { None } else { Some(string(env, &secret)?) };
        let c = Conn::start(&string(env, &private)?, &string(env, &server)?, secret.as_deref()).map_err(io_err)?;
        Ok::<_, jni::errors::Error>(Box::into_raw(Box::new(c)) as jlong)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_soapbox_Proto_hello<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    h: jlong,
) -> JByteArray<'l> {
    env.with_env(|env| env.byte_array_from_slice(&conn(h).hello)).resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_soapbox_Proto_finish<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    h: jlong,
    frame: JByteArray<'l>,
) {
    env.with_env(|env| conn(h).finish(&env.convert_byte_array(&frame)?).map_err(io_err))
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_soapbox_Proto_seal<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    h: jlong,
    msg: JString<'l>,
    blob: JByteArray<'l>,
) -> JObjectArray<'l> {
    env.with_env(|env| {
        let blob = if blob.is_null() { None } else { Some(env.convert_byte_array(&blob)?) };
        let frames = conn(h).seal(&string(env, &msg)?, blob).map_err(io_err)?;
        let out = env.new_object_array(frames.len() as i32, jni::jni_str!("[B"), JObject::null())?;
        for (i, f) in frames.iter().enumerate() {
            let a = env.byte_array_from_slice(f)?;
            out.set_element(env, i, &a)?;
        }
        Ok::<_, jni::errors::Error>(out)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// Returns null until a message's last fragment arrives, then [json, blob or null].
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_soapbox_Proto_open<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    h: jlong,
    frame: JByteArray<'l>,
) -> JObjectArray<'l> {
    env.with_env(|env| {
        let Some((json, blob)) = conn(h).open(&env.convert_byte_array(&frame)?).map_err(io_err)? else {
            return Ok(JObjectArray::<JObject>::null());
        };
        let out = env.new_object_array(2, jni::jni_str!("java/lang/Object"), JObject::null())?;
        let s = JString::from_str(env, json)?;
        out.set_element(env, 0, &s)?;
        if let Some(b) = blob {
            let a = env.byte_array_from_slice(&b)?;
            out.set_element(env, 1, &a)?;
        }
        Ok::<_, jni::errors::Error>(out)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_soapbox_Proto_free<'l>(_env: EnvUnowned<'l>, _: JClass<'l>, h: jlong) {
    if h != 0 {
        drop(unsafe { Box::from_raw(h as *mut Conn) });
    }
}
