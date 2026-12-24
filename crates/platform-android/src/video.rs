//! Videos through `VideoFile.java`, as the encoders of phones are easier to use from there.

use app_shell::{VideoMaker, VideoPlan, VideoWriter};
use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::jint;
use jni::{JNIEnv, JavaVM};
use std::sync::Arc;

/// Has to be called from a thread that comes from Java. Others cannot find the class.
pub fn maker(env: &mut JNIEnv<'_>) -> jni::errors::Result<VideoMaker> {
    let class = env.find_class("dev/icreate/VideoFile")?;
    let class = env.new_global_ref(class)?;
    let vm = Arc::new(env.get_java_vm()?);
    Ok(Arc::new(move |plan| {
        let file = with(&vm, |env| {
            let class = <&JClass<'_>>::from(class.as_obj());
            open(env, class, plan)
        })?;
        Ok(Box::new(Writer {
            vm: vm.clone(),
            file,
        }))
    }))
}

struct Writer {
    vm: Arc<JavaVM>,
    file: GlobalRef,
}

fn open(
    env: &mut JNIEnv<'_>,
    class: &JClass<'_>,
    plan: &VideoPlan,
) -> jni::errors::Result<GlobalRef> {
    let path = env.new_string(plan.path.to_string_lossy())?;
    let numbers = [plan.width, plan.height, plan.rate, plan.bits_per_second];
    let mut values = vec![JValue::Object(&path)];
    values.extend(numbers.map(|v| JValue::Int(v as jint)));
    let file = env.new_object(class, "(Ljava/lang/String;IIII)V", &values)?;
    env.new_global_ref(file)
}

/// With whatever Java throws as text.
fn with<T>(
    vm: &JavaVM,
    call: impl FnOnce(&mut JNIEnv<'_>) -> jni::errors::Result<T>,
) -> Result<T, String> {
    // Until the thread ends, which is when the video is done.
    let env = vm.attach_current_thread_permanently();
    let mut env = env.map_err(|e| e.to_string())?;
    let mut message = None;
    let result = env.with_local_frame(8, |env| {
        let result = call(env);
        if env.exception_check()? {
            let thrown = env.exception_occurred()?;
            env.exception_describe()?;
            env.exception_clear()?;
            message = text_of(env, &thrown).ok();
        }
        result
    });
    result.map_err(|e| message.unwrap_or_else(|| e.to_string()))
}

fn text_of(env: &mut JNIEnv<'_>, object: &JObject<'_>) -> jni::errors::Result<String> {
    let text = env.call_method(object, "toString", "()Ljava/lang/String;", &[])?;
    let text = JString::from(text.l()?);
    Ok(env.get_string(&text)?.into())
}

impl VideoWriter for Writer {
    fn picture(&mut self, nv12: &[u8]) -> Result<(), String> {
        with(&self.vm, |env| {
            // SAFETY: Java only reads from it, and not any more once the call returns.
            let buffer =
                unsafe { env.new_direct_byte_buffer(nv12.as_ptr().cast_mut(), nv12.len())? };
            let values = [JValue::Object(&buffer)];
            env.call_method(&self.file, "picture", "(Ljava/nio/ByteBuffer;)V", &values)
                .map(drop)
        })
    }

    fn finish(self: Box<Self>) -> Result<(), String> {
        with(&self.vm, |env| {
            env.call_method(&self.file, "finish", "()V", &[]).map(drop)
        })
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let closed = with(&self.vm, |env| {
            env.call_method(&self.file, "close", "()V", &[]).map(drop)
        });
        if let Err(e) = closed {
            log::error!("could not close a video: {e}");
        }
    }
}
