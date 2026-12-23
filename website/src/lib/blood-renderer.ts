// Draws a BloodFlow in two passes: the streams and the pool into a field whose
// logarithm is a distance to the nearest edge, so shapes that touch flow
// together, then the field into a lit, wet surface.

import { type BloodFlow, VERTEX_FLOATS } from "./blood-flow";

const FIELD_VERT = `#version 300 es
layout(location = 0) in vec2 aPosition;
layout(location = 1) in vec4 aShape;
uniform vec2 uSize;
out vec2 vPosition;
out vec4 vShape;
void main() {
  vPosition = aPosition;
  vShape = aShape;
  vec2 clip = aPosition / uSize * 2.0 - 1.0;
  gl_Position = vec4(clip.x, -clip.y, 0.0, 1.0);
}`;

const FIELD_FRAG = `#version 300 es
precision highp float;
in vec2 vPosition;
in vec4 vShape;
out vec4 color;
void main() {
  float d;
  if (vShape.w > 0.5) {
    float u = max(vPosition.y + 12.0, 0.0) / (vShape.x + 12.0);
    d = u * u * u;
  } else {
    float u = (vPosition.x - vShape.x) / max(vShape.y, 0.2);
    d = u * u;
  }
  float f = exp(-2.6 * d);
  color = vec4(f, f * vShape.z, 0.0, 1.0);
}`;

const SURFACE_VERT = `#version 300 es
void main() {
  vec2 p = vec2(gl_VertexID == 1 ? 3.0 : -1.0, gl_VertexID == 2 ? 3.0 : -1.0);
  gl_Position = vec4(p, 0.0, 1.0);
}`;

const SURFACE_FRAG = `#version 300 es
precision highp float;
uniform sampler2D uField;
uniform vec2 uSize;
uniform float uRatio;
out vec4 color;

float hash(vec2 p) {
  vec3 q = fract(vec3(p.xyx) * 0.1031);
  q += dot(q, q.yzx + 33.33);
  return fract((q.x + q.y) * q.z);
}
float noise(vec2 p) {
  vec2 i = floor(p);
  vec2 f = fract(p);
  vec2 s = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  return mix(mix(hash(i), hash(i + vec2(1, 0)), s.x), mix(hash(i + vec2(0, 1)), hash(i + vec2(1, 1)), s.x), s.y);
}

// x: how far inside the edge, 0 at the edge. y: height in CSS pixels.
vec2 surface(vec2 p) {
  vec2 f = texture(uField, vec2(p.x, uSize.y - p.y) / uSize).rg;
  float inside = 1.0 + log(max(f.r, 1e-6)) / 2.6;
  if (inside <= 0.0) return vec2(inside, 0.0);
  float thickness = f.g / f.r;
  float ripple = noise(p / vec2(38.0, 70.0)) * 0.55 + noise(p / vec2(13.0, 26.0) + 9.0) * 0.45 - 0.5;
  return vec2(inside, thickness * min(inside, 1.0 + 0.3 * (inside - 1.0)) * (1.0 + 0.62 * ripple));
}

float box(vec2 q, vec2 centre, vec2 extent, float soft) {
  vec2 d = abs(q - centre) - extent;
  return smoothstep(soft, -soft, max(d.x, d.y));
}

// What a surface tilted by slope q mirrors: a tall window up and to the left,
// a strip light on the right, and a dim ceiling. Blur is how much the slope
// changes within a pixel, which keeps small highlights from flickering.
float room(vec2 q, float blur) {
  float soft = 0.05 + blur;
  float window = box(q, vec2(-0.46, -0.14), vec2(0.12, 0.34), soft) / (1.0 + blur * 3.0);
  float strip = box(q, vec2(0.62, -0.05), vec2(0.05, 0.5), soft) / (1.0 + blur * 6.0);
  float ceiling = smoothstep(0.02, -0.5, q.y);
  float haze = exp(-dot(q - vec2(-0.3, -0.25), q - vec2(-0.3, -0.25)) * 9.0);
  return window + strip * 0.13 + ceiling * 0.05 + haze * 0.02;
}

vec3 tone(vec3 c) {
  c = c * (2.51 * c + 0.03) / (c * (2.43 * c + 0.59) + 0.14);
  return pow(clamp(c, 0.0, 1.0), vec3(1.0 / 2.2));
}

void main() {
  vec2 p = vec2(gl_FragCoord.x, uSize.y * uRatio - gl_FragCoord.y) / uRatio;

  float lit = exp(-dot((p - uSize * vec2(0.36, 0.1)) / uSize.y, (p - uSize * vec2(0.36, 0.1)) / uSize.y) * 1.5);
  float grain = noise(p / 2.3) * 0.5 + noise(p / 7.0) * 0.5;
  vec3 wall = mix(vec3(0.0020, 0.0007, 0.0008), vec3(0.0125, 0.0024, 0.0028), lit) * (0.93 + 0.14 * grain);

  float shade = 0.0;
  for (int i = 1; i <= 4; i++) {
    float h = surface(p - vec2(1.5, 2.3) * float(i)).y;
    shade += smoothstep(0.0, 4.0, h - float(i) * 0.6);
  }
  wall *= 1.0 - 0.62 * min(shade / 3.0, 1.0);

  vec2 s = surface(p);
  float e = max(0.8, 1.0 / uRatio);
  vec2 sl = surface(p - vec2(e, 0));
  vec2 sr = surface(p + vec2(e, 0));
  vec2 su = surface(p - vec2(0, e));
  vec2 sd = surface(p + vec2(0, e));
  vec2 rise = vec2(sr.x - sl.x, sd.x - su.x) / (2.0 * e);
  float cover = clamp(s.x / max(length(rise) / uRatio, 1e-4) + 0.5, 0.0, 1.0);

  vec3 outColor = wall;
  if (cover > 0.0) {
    vec2 slope = vec2(sr.y - sl.y, sd.y - su.y) / (2.0 * e);
    vec3 n = normalize(vec3(-slope, 1.0));
    vec3 light = normalize(vec3(-0.5, -0.62, 0.62));
    float h = s.y;

    // Red travels through blood several times farther than green or blue.
    vec3 through = exp(-vec3(0.20, 2.6, 2.3) * h);
    vec3 thin = vec3(0.21, 0.0016, 0.0024);
    vec3 thick = vec3(0.020, 0.0002, 0.0005);
    vec3 body = mix(thin, thick, 1.0 - exp(-h * 0.34)) * (1.0 - exp(-h * 1.1));
    float diffuse = 0.34 + 0.80 * max(dot(n, light), 0.0);
    vec3 lighting = body * diffuse * (0.5 + 0.7 * lit);
    // Light entering a bead gathers on the side facing away from it.
    float gathered = max(dot(normalize(vec3(-n.xy, 0.35)), light), 0.0);
    lighting += vec3(0.15, 0.001, 0.002) * pow(gathered, 3.0) * smoothstep(0.1, 0.7, length(slope)) * exp(-h * 0.12);

    float blur = min(abs(sl.y + sr.y - 2.0 * h) / (e * e * uRatio), 0.6);
    float mirror = 0.028 + 0.972 * pow(1.0 - n.z, 5.0);
    vec3 reflection = vec3(1.0, 0.95, 0.92) * room(-slope, blur) * mirror * 14.0;
    outColor = mix(wall, wall * through * 0.6 + lighting + reflection, cover);
  }
  color = vec4(tone(outColor * 1.5) + (hash(gl_FragCoord.xy) - 0.5) / 255.0, 1.0);
}`;

function program(gl: WebGL2RenderingContext, vert: string, frag: string) {
  const prog = gl.createProgram();
  for (const [type, source] of [
    [gl.VERTEX_SHADER, vert],
    [gl.FRAGMENT_SHADER, frag],
  ] as const) {
    const shader = gl.createShader(type)!;
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    gl.attachShader(prog, shader);
    gl.deleteShader(shader);
  }
  gl.linkProgram(prog);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
    const log = gl.getAttachedShaders(prog)!.map((shader) => gl.getShaderInfoLog(shader));
    throw new Error([gl.getProgramInfoLog(prog), ...log].join("\n"));
  }
  return prog;
}

export interface BloodRenderer {
  resize: (width: number, height: number, ratio: number) => void;
  draw: (flow: BloodFlow) => void;
}

/** Null where the browser has no WebGL2 or can't blend into float textures. */
export function createBloodRenderer(canvas: HTMLCanvasElement): BloodRenderer | null {
  const gl = canvas.getContext("webgl2", { alpha: false, antialias: false, depth: false, powerPreference: "low-power" });
  if (!gl || !(gl.getExtension("EXT_color_buffer_float") || gl.getExtension("EXT_color_buffer_half_float"))) return null;

  const fieldProgram = program(gl, FIELD_VERT, FIELD_FRAG);
  const surfaceProgram = program(gl, SURFACE_VERT, SURFACE_FRAG);
  const fieldSize = gl.getUniformLocation(fieldProgram, "uSize");
  const size = gl.getUniformLocation(surfaceProgram, "uSize");
  const pixelRatio = gl.getUniformLocation(surfaceProgram, "uRatio");

  const strips = gl.createVertexArray();
  const blank = gl.createVertexArray();
  const buffer = gl.createBuffer();
  gl.bindVertexArray(strips);
  gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
  const stride = VERTEX_FLOATS * 4;
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 2, gl.FLOAT, false, stride, 0);
  gl.enableVertexAttribArray(1);
  gl.vertexAttribPointer(1, 4, gl.FLOAT, false, stride, 8);

  const field = gl.createTexture();
  const target = gl.createFramebuffer();
  gl.blendFunc(gl.ONE, gl.ONE);

  let width = 1;
  let height = 1;
  let ratio = 1;

  return {
    resize(w, h, r) {
      width = w;
      height = h;
      ratio = r;
      canvas.width = Math.round(w * r);
      canvas.height = Math.round(h * r);
      gl.bindTexture(gl.TEXTURE_2D, field);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA16F, canvas.width, canvas.height, 0, gl.RGBA, gl.HALF_FLOAT, null);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      gl.bindFramebuffer(gl.FRAMEBUFFER, target);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, field, 0);
    },
    draw(flow) {
      const count = flow.build();
      gl.viewport(0, 0, canvas.width, canvas.height);

      gl.bindFramebuffer(gl.FRAMEBUFFER, target);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.enable(gl.BLEND);
      gl.useProgram(fieldProgram);
      gl.uniform2f(fieldSize, width, height);
      gl.bindVertexArray(strips);
      gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
      gl.bufferData(gl.ARRAY_BUFFER, flow.vertices.subarray(0, count * VERTEX_FLOATS), gl.STREAM_DRAW);
      for (const strip of flow.strips) gl.drawArrays(gl.TRIANGLE_STRIP, strip.first, strip.count);

      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.disable(gl.BLEND);
      gl.useProgram(surfaceProgram);
      gl.uniform2f(size, width, height);
      gl.uniform1f(pixelRatio, ratio);
      gl.bindTexture(gl.TEXTURE_2D, field);
      gl.bindVertexArray(blank);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    },
  };
}
