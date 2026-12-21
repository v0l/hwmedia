use jni::objects::{JIntArray, JObject, JValue};
use jni::{JNIEnv, JavaVM};

use super::android::{no_java_vm_reason, AudioSystem, Output, Profile};
use super::android_table as table;

pub struct JniAudioSystem {
    vm: JavaVM,
    context: jni::objects::GlobalRef,
}

impl JniAudioSystem {
    pub fn from_ndk_context() -> Result<JniAudioSystem, String> {
        if !ndk_context_ready() {
            return Err(no_java_vm_reason());
        }
        let ctx = ndk_context::android_context();
        let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
        let env = vm
            .attach_current_thread_permanently()
            .map_err(|e| e.to_string())?;
        let context = unsafe { JObject::from_raw(ctx.context().cast()) };
        let context = env.new_global_ref(context).map_err(|e| e.to_string())?;
        Ok(JniAudioSystem { vm, context })
    }

    fn with_env<T>(
        &self,
        f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>,
    ) -> Result<T, String> {
        let mut env = self.vm.attach_current_thread().map_err(|e| e.to_string())?;
        let result = f(&mut env, self.context.as_obj());
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_describe();
            let _ = env.exception_clear();
            return Err("a Java exception was thrown".into());
        }
        result.map_err(|e| e.to_string())
    }
}

fn ndk_context_ready() -> bool {
    static HOOK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = HOOK.lock();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let ready = std::panic::catch_unwind(|| ndk_context::android_context().vm().is_null())
        .is_ok_and(|null| !null);
    std::panic::set_hook(previous);
    ready
}

fn audio_manager<'a>(env: &mut JNIEnv<'a>, context: &JObject) -> jni::errors::Result<JObject<'a>> {
    let name = env.new_string("audio")?;
    env.call_method(
        context,
        "getSystemService",
        "(Ljava/lang/String;)Ljava/lang/Object;",
        &[JValue::Object(&name)],
    )?
    .l()
}

fn media_attributes<'a>(env: &mut JNIEnv<'a>) -> jni::errors::Result<JObject<'a>> {
    let builder = env.new_object("android/media/AudioAttributes$Builder", "()V", &[])?;
    let sig = "(I)Landroid/media/AudioAttributes$Builder;";
    let builder = env
        .call_method(
            &builder,
            "setUsage",
            sig,
            &[JValue::Int(table::USAGE_MEDIA)],
        )?
        .l()?;
    let builder = env
        .call_method(
            &builder,
            "setContentType",
            sig,
            &[JValue::Int(table::CONTENT_TYPE_MOVIE)],
        )?
        .l()?;
    env.call_method(&builder, "build", "()Landroid/media/AudioAttributes;", &[])?
        .l()
}

fn int_array(env: &mut JNIEnv, array: JObject) -> jni::errors::Result<Vec<i32>> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let array = JIntArray::from(array);
    let len = env.get_array_length(&array)? as usize;
    let mut out = vec![0i32; len];
    env.get_int_array_region(&array, 0, &mut out)?;
    Ok(out)
}

fn profile(env: &mut JNIEnv, p: &JObject) -> jni::errors::Result<Profile> {
    let encoding = env.call_method(p, "getFormat", "()I", &[])?.i()?;
    let rates = env.call_method(p, "getSampleRates", "()[I", &[])?.l()?;
    let masks = env.call_method(p, "getChannelMasks", "()[I", &[])?.l()?;
    let index_masks = env
        .call_method(p, "getChannelIndexMasks", "()[I", &[])?
        .l()?;
    let encapsulation = env
        .call_method(p, "getEncapsulationType", "()I", &[])?
        .i()?;
    Ok(Profile {
        encoding,
        sample_rates: int_array(env, rates)?
            .into_iter()
            .map(|r| r as u32)
            .collect(),
        channel_masks: int_array(env, masks)?,
        channel_index_masks: int_array(env, index_masks)?,
        encapsulation,
    })
}

fn profile_list(env: &mut JNIEnv, list: JObject) -> jni::errors::Result<Vec<Profile>> {
    let size = env.call_method(&list, "size", "()I", &[])?.i()?;
    let mut out = Vec::new();
    for i in 0..size {
        let item = env
            .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?
            .l()?;
        out.push(profile(env, &item)?);
    }
    Ok(out)
}

fn device_profiles(env: &mut JNIEnv, device: &JObject, api: i32) -> Vec<Profile> {
    if api < super::android::DEVICE_PROFILES_API {
        return Vec::new();
    }
    let list = env
        .call_method(device, "getAudioProfiles", "()Ljava/util/List;", &[])
        .and_then(|v| v.l())
        .and_then(|l| profile_list(env, l));
    list.unwrap_or_else(|_| {
        let _ = env.exception_clear();
        Vec::new()
    })
}

impl AudioSystem for JniAudioSystem {
    fn api_level(&self) -> Result<i32, String> {
        self.with_env(|env, _| {
            env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
                .i()
        })
    }

    fn outputs(&self) -> Result<Vec<Output>, String> {
        let api = self.api_level()?;
        self.with_env(|env, context| {
            let manager = audio_manager(env, context)?;
            let devices = env
                .call_method(
                    &manager,
                    "getDevices",
                    "(I)[Landroid/media/AudioDeviceInfo;",
                    &[JValue::Int(table::GET_DEVICES_OUTPUTS)],
                )?
                .l()?;
            let devices = jni::objects::JObjectArray::from(devices);
            let len = env.get_array_length(&devices)?;
            let mut out = Vec::new();
            for i in 0..len {
                let device = env.get_object_array_element(&devices, i)?;
                let id = env.call_method(&device, "getId", "()I", &[])?.i()?;
                let device_type = env.call_method(&device, "getType", "()I", &[])?.i()?;
                let name = env
                    .call_method(&device, "getProductName", "()Ljava/lang/CharSequence;", &[])?
                    .l()?;
                let name = env
                    .call_method(&name, "toString", "()Ljava/lang/String;", &[])?
                    .l()?;
                let name: String = env.get_string(&name.into())?.into();
                let profiles = device_profiles(env, &device, api);
                out.push(Output {
                    id,
                    device_type,
                    name,
                    profiles,
                });
            }
            Ok(out)
        })
    }

    fn routed_output_ids(&self) -> Result<Vec<i32>, String> {
        self.with_env(|env, context| {
            let manager = audio_manager(env, context)?;
            let attributes = media_attributes(env)?;
            let list = env
                .call_method(
                    &manager,
                    "getAudioDevicesForAttributes",
                    "(Landroid/media/AudioAttributes;)Ljava/util/List;",
                    &[JValue::Object(&attributes)],
                )?
                .l()?;
            let size = env.call_method(&list, "size", "()I", &[])?.i()?;
            let mut ids = Vec::new();
            for i in 0..size {
                let device = env
                    .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?
                    .l()?;
                ids.push(env.call_method(&device, "getId", "()I", &[])?.i()?);
            }
            Ok(ids)
        })
    }

    fn direct_profiles(&self) -> Result<Vec<Profile>, String> {
        self.with_env(|env, context| {
            let manager = audio_manager(env, context)?;
            let attributes = media_attributes(env)?;
            let list = env
                .call_method(
                    &manager,
                    "getDirectProfilesForAttributes",
                    "(Landroid/media/AudioAttributes;)Ljava/util/List;",
                    &[JValue::Object(&attributes)],
                )?
                .l()?;
            profile_list(env, list)
        })
    }

    fn direct_playback_supported(
        &self,
        encoding: i32,
        sample_rate: u32,
        channel_mask: i32,
    ) -> Result<bool, String> {
        self.with_env(|env, _| {
            let attributes = media_attributes(env)?;
            let builder = env.new_object("android/media/AudioFormat$Builder", "()V", &[])?;
            let sig = "(I)Landroid/media/AudioFormat$Builder;";
            let builder = env
                .call_method(&builder, "setEncoding", sig, &[JValue::Int(encoding)])?
                .l()?;
            let builder = env
                .call_method(
                    &builder,
                    "setSampleRate",
                    sig,
                    &[JValue::Int(sample_rate as i32)],
                )?
                .l()?;
            let builder = env
                .call_method(
                    &builder,
                    "setChannelMask",
                    sig,
                    &[JValue::Int(channel_mask)],
                )?
                .l()?;
            let format = env
                .call_method(&builder, "build", "()Landroid/media/AudioFormat;", &[])?
                .l()?;
            env.call_static_method(
                "android/media/AudioTrack",
                "isDirectPlaybackSupported",
                "(Landroid/media/AudioFormat;Landroid/media/AudioAttributes;)Z",
                &[JValue::Object(&format), JValue::Object(&attributes)],
            )?
            .z()
        })
    }
}
