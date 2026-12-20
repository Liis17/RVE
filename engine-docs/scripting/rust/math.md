# Vectors and rotations

Vec3 supports addition, subtraction and scalar multiplication and division. Quat supports multiplication and unary minus. Euler angles use degrees. Normalizing zero or nonfinite length returns ZERO for vectors and IDENTITY for quaternions. Zero forward gives identity in look_rotation. A parallel up vector selects a fallback axis. Dot returns a scalar, cross a perpendicular vector. Use t from 0 to 1 for interpolation between endpoints. Slerp interpolates along a spherical arc.

`Quat::default()` is `Quat::IDENTITY`. The vector constants X, Y and Z are positive unit vectors. `length_squared` avoids the square root used by `length`. `is_finite` checks all coordinates. Quaternion conjugation negates the vector part and preserves w.

## Concepts

Use vectors for positions and directions. A quaternion represents orientation and can rotate a direction without translating it.

## Reference

### Vec3

Three-dimensional vector used by script APIs. Angles are expressed in degrees by `Quat`.

```rust
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
```

### Vec3::ZERO

```rust
pub const ZERO: Self = Self::new(0.0, 0.0, 0.0);
```

### Vec3::X

```rust
pub const X: Self = Self::new(1.0, 0.0, 0.0);
```

### Vec3::Y

```rust
pub const Y: Self = Self::new(0.0, 1.0, 0.0);
```

### Vec3::Z

```rust
pub const Z: Self = Self::new(0.0, 0.0, 1.0);
```

### Vec3::new

Store the three coordinates in x, y, z order.

```rust
pub const fn new(x: f32, y: f32, z: f32) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `x` | `f32` | Required |
| `y` | `f32` | Required |
| `z` | `f32` | Required |

### Vec3::dot

```rust
pub fn dot(self, rhs: Self) -> f32;
```

| Parameter | Type | Requirement |
|---|---|---|
| `rhs` | `Self` | Required |

### Vec3::cross

```rust
pub fn cross(self, rhs: Self) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `rhs` | `Self` | Required |

### Vec3::length_squared

```rust
pub fn length_squared(self) -> f32;
```

### Vec3::length

```rust
pub fn length(self) -> f32;
```

### Vec3::normalize

Returns zero for a zero or non-finite vector.

```rust
pub fn normalize(self) -> Self;
```

### Vec3::lerp

Return self + (rhs - self) * t. Values outside the unit interval extrapolate.

```rust
pub fn lerp(self, rhs: Self, t: f32) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `rhs` | `Self` | Required |
| `t` | `f32` | Required |

### Vec3::is_finite

```rust
pub fn is_finite(self) -> bool;
```

### Quat

Unit quaternion using right-handed, Y-up rotations and YXZ Euler angles in degrees.

```rust
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}
```

### Quat::IDENTITY

```rust
pub const IDENTITY: Self = Self::new(0.0, 0.0, 0.0, 1.0);
```

### Quat::new

Store components in x, y, z, w order without normalization.

```rust
pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `x` | `f32` | Required |
| `y` | `f32` | Required |
| `z` | `f32` | Required |
| `w` | `f32` | Required |

### Quat::from_euler

```rust
pub fn from_euler(euler_deg: Vec3) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `euler_deg` | `Vec3` | Required |

### Quat::to_euler

```rust
pub fn to_euler(self) -> Vec3;
```

### Quat::dot

```rust
pub fn dot(self, rhs: Self) -> f32;
```

| Parameter | Type | Requirement |
|---|---|---|
| `rhs` | `Self` | Required |

### Quat::normalize

```rust
pub fn normalize(self) -> Self;
```

### Quat::conjugate

```rust
pub fn conjugate(self) -> Self;
```

### Quat::rotate_vec3

Apply this rotation to a vector and return the rotated vector.

```rust
pub fn rotate_vec3(self, value: Vec3) -> Vec3;
```

| Parameter | Type | Requirement |
|---|---|---|
| `value` | `Vec3` | Required |

### Quat::lerp

Choose the sign of the second quaternion for the shorter arc, blend components and normalize the result.

```rust
pub fn lerp(self, rhs: Self, t: f32) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `rhs` | `Self` | Required |
| `t` | `f32` | Required |

### Quat::slerp

```rust
pub fn slerp(self, rhs: Self, t: f32) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `rhs` | `Self` | Required |
| `t` | `f32` | Required |

### Quat::look_rotation

Builds a rotation whose local +Z axis points along `forward` and +Y follows `up`. Zero forward returns identity; parallel up is resolved with a deterministic world axis.

```rust
pub fn look_rotation(forward: Vec3, up: Vec3) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `forward` | `Vec3` | Required |
| `up` | `Vec3` | Required |

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Script, Vec3};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.log_info(Vec3::X.cross(Vec3::Y).z.to_string());
    }
}
```

```rust
use rve_sdk::{Context, Quat, Script, Vec3};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let q = Quat::from_euler(Vec3::new(0.0, 90.0, 0.0));
        let v = q.rotate_vec3(Vec3::Z);
        ctx.transform.position = [v.x, v.y, v.z];
    }
}
```

Blend two directions and compare the rotated forward axis to the target.

```rust
use rve_sdk::{Context, Quat, Script, Vec3};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let target = Vec3::Z.lerp(Vec3::X, 0.5);
        if !target.is_finite() || target.length_squared() == 0.0 { return; }
        let forward = target.normalize();
        let goal = Quat::look_rotation(forward, Vec3::Y);
        let halfway = Quat::IDENTITY.slerp(goal, 0.5).normalize();
        let facing = halfway.rotate_vec3(Vec3::Z);
        ctx.log_info(format!("length={} alignment={}", target.length(), facing.dot(forward)));
        let angles = halfway.to_euler();
        ctx.transform.rotation_deg = [angles.x, angles.y, angles.z];
    }
}
```

### Convert a direction to local space

Attach Probe to a root object. The conjugate of its unit rotation maps world directions back into its local axes.

```rust
use rve_sdk::{Context, Script, Quat, Vec3};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let [x, y, z] = ctx.transform.rotation_deg;
        let rotation = Quat::from_euler(Vec3::new(x, y, z));
        let local = rotation.conjugate().rotate_vec3(Vec3::Z);
        ctx.log_info(format!("World +Z in local space: {local:?}"));
    }
}
```

## Pitfalls

The local transform stores Euler angles in degrees. Do not pass radians directly or treat a rotated direction as a world position.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
