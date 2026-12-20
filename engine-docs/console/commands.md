# Commands and logging

Discover commands with `help`. The catalog changes with live scripts.

## Concepts

- `help [prefix]` lists names and descriptions in alphabetical order, optionally filtering by case-insensitive prefix.
- `clear` clears console output. Both help and clear are reserved.
- `profile` in the development player prints the current CPU phase, GPU pass and startup reports, or a message if no data is ready. It takes no arguments and takes precedence over a script command with that name. F3 toggles the live profiler overlay. Extra arguments, unknown commands and callback failures produce diagnostics.
- `name [arg ...]` passes strings split on whitespace. Use double quotes for spaces and `\"` for an embedded quote. Names normalize to lowercase and must match `[a-z][a-z0-9_.]{0,63}` (the first character is a lowercase letter).
- Lua `rve.console.register(name, callback[, description])` installs a function receiving a one-based array of arguments. `rve.console.unregister(name)` removes your registration. Register inside lifecycle callbacks. Duplicate names and removing another instance's command raise errors. Returning a string from the Lua callback prints it as info. Disabling or destroying the owner removes registrations.
- Rust `ctx.console.register(name: &str, description: Option<&str>)` and `unregister(name: &str)` return `Result<(), String>`. Dispatch uses `Script::on_command(&mut self, ctx: &mut Context<'_>, name: &str, args: &[&str])`.
- Lua `rve.console.write(message[, level])` accepts a string and `info` (default) or `log`, `warning` or `warn`, or `error`. Invalid levels raise errors. Rust `ctx.console.write(message, level)` takes a string and `ConsoleLevel::{Log, Warning, Error}`. Shortcuts in both languages are `log_info(message)`, `log_warn(message)`, `log_error(message)` on `rve` or `ctx`. Lua also provides `rve.log(message)` for info. Logging returns no value.
- The player console keeps 2,000 lines with severity, source and text, dropping the oldest and suppressing consecutive duplicates. Ordinary process output sends informational messages to stdout and warnings/errors to stderr. Editor IPC routes player output to the editor.

## Reference

### `help [prefix]`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| prefix | string | empty | Case-insensitive name prefix |

Print matching catalog entries in name order.

```text
> help cl
clear — clear console output
```

### `clear`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Discard output and echo the submitted line.

```text
> clear
```

### `profile`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Print available reports. This session shows the response before the first report.

```text
> profile
данных профайлера ещё нет
```

### `echo [arg ...]`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| arg | string | empty list | Quote spaces |

With Echo below installed, join arguments with spaces and log the result.

```text
> echo "north gate"
north gate
```

Use Lua calls directly in Echo's start callback. Place one Rust helper at module scope and call `example(ctx)` from `on_start`. Test removal after registration. Each log call appends one message and returns no value.

### register

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string | required | Valid unreserved name |
| callback | Lua function | required in Lua | Receives arguments |
| description | string | optional | Help text |

Install a command. Rust routes calls to `on_command`.

```lua
rve.console.register("ping", function(args) return "pong" end, "Test response")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.console.register("ping", Some("Test response"));
}
```

### unregister

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string | required | Own registration |

Remove the command owned by this instance.

```lua
rve.console.unregister("ping")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.console.unregister("ping");
}
```

### write

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| message | string | required | Log text |
| level | string / ConsoleLevel | info in Lua | Required in Rust, levels above |

Choose severity explicitly.

```lua
rve.console.write("Missing target", "warn")
```


```rust
use rve_sdk::{ConsoleLevel, Context};

fn example(ctx: &mut Context<'_>) {
    ctx.console.write("Missing target", ConsoleLevel::Warning);
}
```

### log_info

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| message | string | required | Log text |

Info.

```lua
rve.log_info("Checkpoint")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    ctx.log_info("Checkpoint");
}
```

### log_warn

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| message | string | required | Log text |

Warning.

```lua
rve.log_warn("Checkpoint")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    ctx.log_warn("Checkpoint");
}
```

### log_error

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| message | string | required | Log text |

Error.

```lua
rve.log_error("Checkpoint")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    ctx.log_error("Checkpoint");
}
```

### log

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| message | string | required | Log text |

Info alias in Lua.

```lua
rve.log("Checkpoint")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    ctx.log_info("Checkpoint");
}
```

### `on_command`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| ctx | Context | required | Current Rust callback |
| name | string | required | Normalized command |
| args | string array | required | Arguments without command name |

Return unit. Copy the method from this example into the existing Echo implementation to handle ping alongside echo.

```rust
use rve_sdk::{Context, Script};

struct Echo;

impl Script for Echo {
    fn on_command(&mut self, ctx: &mut Context<'_>, name: &str, args: &[&str]) {
        match name {
            "ping" => ctx.log_info("pong"),
            "echo" => ctx.log_info(args.join(" ")),
            _ => {}
        }
    }
}
```

## Examples

In the player, try `help pro` then `profile` to inspect frame timings. Try `help cl` and then `clear`. For a command with arguments, install this script and enter `echo "north gate"`.

Save the Lua version as `Assets/Echo.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project's `Scripts/src/lib.rs`, build scripts and attach the heavy script `Echo`. See [Scripting](../scripting/README.md).

```lua
local Echo = {}
function Echo:on_start()
  rve.console.register("echo", function(args)
    rve.console.write(table.concat(args, " "))
  end, "Print arguments")
end
return Echo
```

```rust
use rve_sdk::*;
struct Echo;
impl Script for Echo {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Err(e) = ctx.console.register("echo", Some("Print arguments")) {
            ctx.log_error(e);
        }
    }
    fn on_command(&mut self, ctx: &mut Context<'_>, name: &str, args: &[&str]) {
        if name == "echo" { ctx.log_info(args.join(" ")); }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Echo))
}
rve_sdk::export_scripts! { "Echo" => create }
```

## Pitfalls

Extra built-in arguments print a usage error. Register once per owner and avoid `profile` in the development player. In Rust, handle registration and removal errors before relying on a command.

## See also

[Opening the overlay](README.md) · [Scripting](../scripting/README.md)
