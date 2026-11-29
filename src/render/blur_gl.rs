//! The blur's passes in plain GL, all in one go: smithay draws each target as a frame of its own
//! (with a fence and a flush), which for a chain of small passes costs more than the passes. Here
//! each pass is a framebuffer switch and one draw, and the GPU gets them in a single submission.

use std::ffi::{CStr, CString};
use std::rc::Rc;

use smithay::backend::renderer::gles::{GlesRenderer, ffi};
use smithay::utils::{Physical, Rectangle};

const VERTEX: &str = r#"
#version 100
attribute vec2 position;
varying vec2 v_coords;

void main() {
    v_coords = position;
    gl_Position = vec4(position * 2.0 - 1.0, 0.0, 1.0);
}
"#;

/// Dual-Kawase, going down a level: the centre and four diagonal neighbours.
const DOWN: &str = r#"
#version 100
precision highp float;
varying vec2 v_coords;
uniform sampler2D src_tex;
uniform vec2 halfpixel;
uniform float offset;

void main() {
    vec2 d = halfpixel * offset;
    vec4 sum = texture2D(src_tex, v_coords) * 4.0;
    sum += texture2D(src_tex, v_coords - d);
    sum += texture2D(src_tex, v_coords + d);
    sum += texture2D(src_tex, v_coords + vec2(d.x, -d.y));
    sum += texture2D(src_tex, v_coords - vec2(d.x, -d.y));
    gl_FragColor = sum / 8.0;
}
"#;

/// Dual-Kawase, going up a level: eight samples on a ring.
const UP: &str = r#"
#version 100
precision highp float;
varying vec2 v_coords;
uniform sampler2D src_tex;
uniform vec2 halfpixel;
uniform float offset;

void main() {
    vec2 d = halfpixel * offset;
    vec4 sum = texture2D(src_tex, v_coords + vec2(-d.x * 2.0, 0.0));
    sum += texture2D(src_tex, v_coords + vec2(-d.x, d.y)) * 2.0;
    sum += texture2D(src_tex, v_coords + vec2(0.0, d.y * 2.0));
    sum += texture2D(src_tex, v_coords + vec2(d.x, d.y)) * 2.0;
    sum += texture2D(src_tex, v_coords + vec2(d.x * 2.0, 0.0));
    sum += texture2D(src_tex, v_coords + vec2(d.x, -d.y)) * 2.0;
    sum += texture2D(src_tex, v_coords + vec2(0.0, -d.y * 2.0));
    sum += texture2D(src_tex, v_coords + vec2(-d.x, -d.y)) * 2.0;
    gl_FragColor = sum / 12.0;
}
"#;

#[derive(Debug)]
pub struct Program {
    id: ffi::types::GLuint,
    position: ffi::types::GLuint,
    src_tex: ffi::types::GLint,
    halfpixel: ffi::types::GLint,
    offset: ffi::types::GLint,
}

/// The programs and the quad they draw, per GL context.
#[derive(Debug)]
pub struct BlurGl {
    pub down: Program,
    pub up: Program,
    quad: ffi::types::GLuint,
    /// GLES 3 or newer: framebuffers can be copied with a blit (the blur behind windows).
    pub blit: bool,
}

unsafe fn shader(gl: &ffi::Gles2, kind: ffi::types::GLenum, source: &str) -> Result<ffi::types::GLuint, String> {
    unsafe {
        let shader = gl.CreateShader(kind);
        let source = CString::new(source).map_err(|e| e.to_string())?;
        gl.ShaderSource(shader, 1, &source.as_ptr(), std::ptr::null());
        gl.CompileShader(shader);
        let mut ok = 0;
        gl.GetShaderiv(shader, ffi::COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut log = vec![0u8; 1024];
            let mut len = 0;
            gl.GetShaderInfoLog(shader, log.len() as i32, &mut len, log.as_mut_ptr().cast());
            gl.DeleteShader(shader);
            return Err(String::from_utf8_lossy(&log[..len.max(0) as usize]).into_owned());
        }
        Ok(shader)
    }
}

unsafe fn program(gl: &ffi::Gles2, fragment: &str) -> Result<Program, String> {
    unsafe {
        let vs = shader(gl, ffi::VERTEX_SHADER, VERTEX)?;
        let fs = shader(gl, ffi::FRAGMENT_SHADER, fragment)?;
        let id = gl.CreateProgram();
        gl.AttachShader(id, vs);
        gl.AttachShader(id, fs);
        gl.LinkProgram(id);
        gl.DeleteShader(vs);
        gl.DeleteShader(fs);
        let mut ok = 0;
        gl.GetProgramiv(id, ffi::LINK_STATUS, &mut ok);
        if ok == 0 {
            gl.DeleteProgram(id);
            return Err("linking the blur program failed".into());
        }
        let name = |n: &str| CString::new(n).expect("no nul in names");
        let position = gl.GetAttribLocation(id, name("position").as_ptr());
        Ok(Program {
            id,
            position: u32::try_from(position).map_err(|_| "no position attribute".to_string())?,
            src_tex: gl.GetUniformLocation(id, name("src_tex").as_ptr()),
            halfpixel: gl.GetUniformLocation(id, name("halfpixel").as_ptr()),
            offset: gl.GetUniformLocation(id, name("offset").as_ptr()),
        })
    }
}

impl BlurGl {
    /// This renderer's programs, compiled on first use.
    pub fn get(renderer: &mut GlesRenderer) -> Option<Rc<BlurGl>> {
        if let Some(blur) = renderer.egl_context().user_data().get::<Rc<BlurGl>>() {
            return Some(blur.clone());
        }
        let compiled = renderer.with_context(|gl| unsafe {
            let down = program(gl, DOWN)?;
            let up = program(gl, UP)?;
            let mut quad = 0;
            gl.GenBuffers(1, &mut quad);
            gl.BindBuffer(ffi::ARRAY_BUFFER, quad);
            let corners: [f32; 8] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            gl.BufferData(ffi::ARRAY_BUFFER, size_of_val(&corners) as isize, corners.as_ptr().cast(), ffi::STATIC_DRAW);
            gl.BindBuffer(ffi::ARRAY_BUFFER, 0);
            let version = gl.GetString(ffi::VERSION);
            let version = if version.is_null() { String::new() } else { CStr::from_ptr(version.cast()).to_string_lossy().into_owned() };
            // "OpenGL ES 3.2 Mesa …"
            let major = version.split_whitespace().find_map(|w| w.split('.').next()?.parse::<u32>().ok());
            Ok::<_, String>(BlurGl { down, up, quad, blit: major.is_some_and(|m| m >= 3) })
        });
        match compiled {
            Ok(Ok(blur)) => {
                let blur = Rc::new(blur);
                let stored = blur.clone();
                renderer.egl_context().user_data().insert_if_missing(move || stored);
                Some(blur)
            }
            Ok(Err(err)) => {
                tracing::error!("blur programs: {err}");
                None
            }
            Err(err) => {
                tracing::error!("blur programs: {err:?}");
                None
            }
        }
    }

    /// Draws `src` (sampled smoothly) over all of the framebuffer `dst` through `program`.
    ///
    /// # Safety
    /// A current GL context, with `dst` a complete framebuffer `size` big and `src` a texture.
    pub unsafe fn pass(&self, gl: &ffi::Gles2, program: &Program, src: ffi::types::GLuint, dst: ffi::types::GLuint, size: (i32, i32), offset: f32) {
        unsafe {
            gl.BindFramebuffer(ffi::FRAMEBUFFER, dst);
            gl.Viewport(0, 0, size.0, size.1);
            gl.UseProgram(program.id);
            gl.ActiveTexture(ffi::TEXTURE0);
            gl.BindTexture(ffi::TEXTURE_2D, src);
            gl.Uniform1i(program.src_tex, 0);
            gl.Uniform2f(program.halfpixel, 0.5 / size.0 as f32, 0.5 / size.1 as f32);
            gl.Uniform1f(program.offset, offset);
            gl.BindBuffer(ffi::ARRAY_BUFFER, self.quad);
            gl.EnableVertexAttribArray(program.position);
            gl.VertexAttribPointer(program.position, 2, ffi::FLOAT, ffi::FALSE, 0, std::ptr::null());
            gl.DrawArrays(ffi::TRIANGLE_STRIP, 0, 4);
            gl.DisableVertexAttribArray(program.position);
        }
    }

    /// In the middle of a frame: copies `from` (a rectangle of the frame's framebuffer, in its
    /// own coordinates) into the first of `levels`, halved, and blurs it there, down the levels
    /// and back up. GL is left as the frame had it.
    ///
    /// # Safety
    /// A current GL context, GLES 3 or newer, inside a frame; `levels` are textures, each half
    /// the one before.
    pub unsafe fn copy_and_blur(
        &self,
        gl: &ffi::Gles2,
        from: Rectangle<i32, Physical>,
        levels: &[(ffi::types::GLuint, (i32, i32))],
        offset: f32,
    ) -> Result<(), String> {
        unsafe {
            let mut target = 0;
            gl.GetIntegerv(ffi::FRAMEBUFFER_BINDING, &mut target);
            let mut viewport = [0; 4];
            gl.GetIntegerv(ffi::VIEWPORT, viewport.as_mut_ptr());
            let mut fbos = Vec::with_capacity(levels.len());
            for &(texture, _) in levels {
                match framebuffer(gl, texture) {
                    Some(fbo) => fbos.push(fbo),
                    None => break,
                }
            }
            let done = if fbos.len() == levels.len() && !levels.is_empty() {
                gl.Disable(ffi::SCISSOR_TEST);
                gl.Disable(ffi::BLEND);
                gl.BindFramebuffer(ffi::READ_FRAMEBUFFER, target as ffi::types::GLuint);
                gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, fbos[0]);
                let (w, h) = levels[0].1;
                let (x0, y0) = (from.loc.x, from.loc.y);
                let (x1, y1) = (x0 + from.size.w, y0 + from.size.h);
                gl.BlitFramebuffer(x0, y0, x1, y1, 0, 0, w, h, ffi::COLOR_BUFFER_BIT, ffi::LINEAR);
                let last = levels.len() - 1;
                for i in 1..=last {
                    self.pass(gl, &self.down, levels[i - 1].0, fbos[i], levels[i].1, offset);
                }
                for i in (0..last).rev() {
                    self.pass(gl, &self.up, levels[i + 1].0, fbos[i], levels[i].1, offset);
                }
                self.done(gl);
                Ok(())
            } else {
                Err("a level can't be drawn into".to_string())
            };
            gl.DeleteFramebuffers(fbos.len() as i32, fbos.as_ptr());
            gl.BindFramebuffer(ffi::FRAMEBUFFER, target as ffi::types::GLuint);
            gl.Viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
            gl.Enable(ffi::SCISSOR_TEST);
            gl.Enable(ffi::BLEND);
            gl.BlendFunc(ffi::ONE, ffi::ONE_MINUS_SRC_ALPHA);
            done
        }
    }

    /// Leaves GL as smithay expects it between frames.
    ///
    /// # Safety
    /// A current GL context.
    pub unsafe fn done(&self, gl: &ffi::Gles2) {
        unsafe {
            gl.BindBuffer(ffi::ARRAY_BUFFER, 0);
            gl.BindTexture(ffi::TEXTURE_2D, 0);
            gl.UseProgram(0);
            gl.BindFramebuffer(ffi::FRAMEBUFFER, 0);
        }
    }
}

/// A framebuffer drawing into `texture`, and its texture set to sample smoothly.
///
/// # Safety
/// A current GL context and a valid texture.
pub unsafe fn framebuffer(gl: &ffi::Gles2, texture: ffi::types::GLuint) -> Option<ffi::types::GLuint> {
    unsafe {
        gl.BindTexture(ffi::TEXTURE_2D, texture);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_S, ffi::CLAMP_TO_EDGE as i32);
        gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_T, ffi::CLAMP_TO_EDGE as i32);
        gl.BindTexture(ffi::TEXTURE_2D, 0);
        let mut fbo = 0;
        gl.GenFramebuffers(1, &mut fbo);
        gl.BindFramebuffer(ffi::FRAMEBUFFER, fbo);
        gl.FramebufferTexture2D(ffi::FRAMEBUFFER, ffi::COLOR_ATTACHMENT0, ffi::TEXTURE_2D, texture, 0);
        let complete = gl.CheckFramebufferStatus(ffi::FRAMEBUFFER) == ffi::FRAMEBUFFER_COMPLETE;
        gl.BindFramebuffer(ffi::FRAMEBUFFER, 0);
        if complete {
            Some(fbo)
        } else {
            gl.DeleteFramebuffers(1, &fbo);
            None
        }
    }
}
