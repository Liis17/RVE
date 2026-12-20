# Commands and logging

Discover commands with `help`. The catalog changes with live scripts.

## Reference

- `help [prefix]` lists names and descriptions in alphabetical order, optionally filtering by case-insensitive prefix.
- `clear` clears console output. Both help and clear are reserved.
- `profile` in the development player prints the current CPU phase, GPU pass and startup reports, or a message if no data is ready. It takes no arguments and takes precedence over a script command with that name. F3 toggles the live profiler overlay. Extra arguments, unknown commands and callback failures produce diagnostics.
- `name [arg ...]` passes strings split on whitespace. Use double quotes for spaces and `\"` for an embedded quote. Names normalize to lowercase and must match `[a-z_][a-z0-9_.]{0,63}`.
- Lua `rve.console.register(name, callback[, description])` installs a function receiving a one-based array of arguments. `rve.console.unregister(name)` removes your registration. Register inside lifecycle callbacks. Duplicate names and removing another instance’s command raise errors. Returning a string from the Lua callback prints it as info. Disabling or destroying the owner removes registrations.
- Rust `ctx.console.register(name: &str, description: Option<&str>)` and `unregister(name: &str)` return `Result<(), String>`. Dispatch uses `Script::on_command(&mut self, ctx: &mut Context<'_>, name: &str, args: &[&str])`.
- Lua `rve.console.write(message[, level])` accepts a string and `info` (default) or `log`, `warning` or `warn`, or `error`. Invalid levels raise errors. Rust `ctx.console.write(message, level)` takes a string and `ConsoleLevel::{Log, Warning, Error}`. Shortcuts in both languages are `log_info(message)`, `log_warn(message)`, `log_error(message)` on `rve` or `ctx`. Lua also provides `rve.log(message)` for info. Logging returns no value.
- The player console keeps 2,000 lines with severity, source and text, dropping the oldest and suppressing consecutive duplicates. Ordinary process output sends informational messages to stdout and warnings/errors to stderr. Editor IPC routes player output to the editor.

## Examples

In the player, try `help pro` then `profile` to inspect frame timings. Try `help cl` and then `clear`. For a command with arguments, install this script and enter `echo "north gate"`.

Save the Lua version as `Assets/Echo.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project’s `Scripts/src/lib.rs`, build scripts and attach the heavy script `Echo`. See [Scripting](../scripting/README.md).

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
