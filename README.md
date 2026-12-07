# Gauge for Kotlin

A [Zed](https://zed.dev/) extension for [Gauge](https://gauge.org/)
projects whose steps are written in Kotlin.

It gives specification (`.spec`) and concept (`.cpt`) files their own
languages, "Gauge Specification" and "Gauge Concept", and starts Gauge's
language server (`gauge daemon --lsp`) for them through a small native
helper, `gauge-kotlin-helper`: one daemon per Gauge project, in the
project's folder, stopped together with the runner it started when Zed
closes the project. The helper is also that runner: it tells Gauge which
steps the project's Kotlin code implements
([below](#kotlin-step-implementations)). If the daemon stops while the project is open, the
helper starts it again with the files you have open, unsaved changes
included. If the daemon it started again stops right away on those same
files, as Gauge does on some half-typed text, the helper waits until you
next edit, open, save or close a file and starts it then. Started again
without any edit in between, five times within a minute, it stays
stopped until you run `editor: restart language server`.

## Install

Gauge for Kotlin runs on macOS and Linux, not on Windows.

You need Zed; Gauge 0.9.0 or later, and the JDK and build tool (Maven or Gradle) your
Gauge project uses, installed where
[Gauge can find them](#where-gauges-tools-are-found). To preview a file
as HTML, Gauge's Spectacle plugin too ([below](#previewing-a-file)). To
debug, nothing more: the extension downloads the debugger the first time
([below](#debugging)). Install Zed's Kotlin extension too (Zed offers it
the first time a `.kt` file opens): it colours the Kotlin step files, and
without it this extension reads them only as saved and is asked nothing
in them.

To build, you need git, a C compiler and Rust. On a Mac, the Xcode
Command Line Tools (`xcode-select --install`) bring git and the
compiler; on Linux, install git and gcc, such as Debian's and Ubuntu's
`git` and `build-essential` packages. Install Rust with
[rustup](https://rustup.rs/): Cargo builds the extension's helper,
`gauge-kotlin-helper`, and Zed compiles the extension itself for Rust's
`wasm32-wasip2` target, which it adds with rustup when it is missing.
With Rust installed another way, such as with Homebrew or Nix, make that
target available yourself, as
[Zed's guide](https://zed.dev/docs/extensions/developing-extensions#developing-an-extension-locally)
says.

1. Install the helper:

   ```sh
   cargo install --locked --git https://github.com/oki07/zed-gauge-kotlin gauge-kotlin-helper
   ```

   Cargo puts it in `~/.cargo/bin`. Zed finds it on the `PATH` your login
   shell sets for the project directory, also when Zed is not started
   from a terminal, so `~/.cargo/bin` must be on that `PATH` (rustup's
   installer adds it). The helper finds `gauge` the same way, and Gauge
   finds Java and your build tool in the same environment.

2. Clone this repository into a folder where it can stay, as Zed loads
   the extension from the clone:

   ```sh
   git clone https://github.com/oki07/zed-gauge-kotlin.git
   ```

3. In Zed, run `zed: install dev extension` from the command palette and
   choose the clone's folder. Zed compiles the extension and fetches its
   grammars, one for specifications and one for concepts, from
   [tree-sitter-gauge](https://github.com/oki07/tree-sitter-gauge) at the
   revision named in `extension.toml`.

Then open a Gauge project. Zed asks whether to trust it ("Unrecognized
Project"); choose "Trust and Continue". Zed starts language servers,
Gauge's included, only in trusted projects. No settings are needed when
`gauge` is on the `PATH` ([below](#where-gauges-tools-are-found)).

When Zed does not find the helper on that `PATH`, the status bar shows
"Failed to run gauge. Click to show error."; under `gauge` in the
language server menu (`lsp tool: toggle menu`), the error says that
`gauge-kotlin-helper` was not found on PATH; and a Gauge task from the
task list stops with the shell's "command not found" for
`gauge-kotlin-helper`. Install the helper as in step 1, then quit Zed and
open it again.

To update, pull the clone and install the helper again with the same
command:

```sh
cd zed-gauge-kotlin
git pull
cargo install --locked --git https://github.com/oki07/zed-gauge-kotlin gauge-kotlin-helper
```

Cargo replaces the helper when this repository has a newer commit, also
when the version is the same; when it has none, Cargo says the helper is
already installed and leaves it. Every build is version 0.1.0;
`cargo install --list` shows the commit the helper was built from.

Then run `zed: rebuild dev extension` in Zed, and quit Zed and open it
again. After the rebuild, Zed does not start the helper again, not even
for a specification you open next, so nothing of Gauge's, such as the
mark on a step with no implementation, shows until Zed starts again.

Zed does not look in its extension registry for updates of a dev
extension, so its `auto_update_extensions` setting is not needed: should
an extension with this one's id, `gauge-kotlin`, ever appear there, it
would not replace this one.

To remove it, choose Uninstall on its card in Zed's Extensions page
(`zed: extensions`), which removes the extension and what it downloaded
(the debugger) but not the clone. Then remove the helper with `cargo
uninstall gauge-kotlin-helper`, and delete the clone.

## Which folders are Gauge projects

A folder is a Gauge project when its `manifest.json` names the project's
language, such as `"Language": "java"`, as Gauge itself requires: in a
folder whose `manifest.json` names none, Gauge's daemon shows an error
and runs without the language's runner. So a `manifest.json` of another
kind, such as a web app's or a browser extension's, does not make a
Gauge project. Open the project's folder in Zed, or a folder above it,
such as a repository that keeps its Gauge tests in a folder of their own:

- When the folder you open is a Gauge project, the daemon runs there.
- Otherwise, a specification, concept or Kotlin file you open belongs to
  the nearest Gauge project, from the file's own folder up to the one you
  opened, and the daemon of that Gauge project runs in its folder.
  Each Gauge project gets its own daemon, so specifications of two
  projects in one window are each checked against their own project.
  Project symbols (`project symbols: toggle`) come from the project of the
  file you last worked in.
- A file in no Gauge project keeps its colours and snippets; no daemon
  runs for it, no message is shown, and nothing is written in its
  folder. Zed starts the helper for Kotlin files too, so it also runs,
  idle, in a Kotlin project that has no Gauge project. A `manifest.json`
  made while Zed is open, in the file's folder or a folder above it,
  makes it part of a Gauge project as soon as it is saved naming the
  language, without restarting Zed. Gauge reads `manifest.json` when its
  daemon starts, so the daemon of such a project, or of any project below
  a folder you opened that is not one itself, starts again when you save a
  change to its `manifest.json`, and stops if it names no language any
  more.

This extension covers specifications and concepts, and reads the Kotlin
files that implement the steps. Zed colours and checks those files with
its own Kotlin extension ([Install](#install)).

## Kotlin step implementations

Gauge learns which steps are implemented, and where, from the language
runner of the project's language. A Gauge project with Kotlin steps is a
Java project to Gauge (`"Language": "java"` in `manifest.json`), and
Gauge's Java runner reads Java sources only. So the helper starts Gauge's
daemon with a Gauge home of its own, in your system's folder for
temporary files: your Gauge configuration and plugins
([Gauge's home](#gauges-home)), linked, with the helper itself in place
of the Java runner. The helper removes it when it
exits; one left by a helper that was killed is removed by the next helper
that starts. It reads the project's Kotlin
sources and answers Gauge's questions about them. Only the daemon uses
it: specifications run with `gauge run` and Gauge's Java runner, as
before. A step function's Kotlin is not compiled for this, so the steps
are known as you type them, before you save.

A Kotlin file changed outside Zed, by a pull, a branch switch, a stash
or another editor, is read again when Zed reports the change, so the
steps it adds or removes are marked without restarting Zed. While Zed
has the file open, its text in Zed is what counts, unsaved changes
included, until you close it. Gauge's own Java runner does not read a
changed file again; this one departs from it there on purpose.

The sources read are the `.kt` files in the project's folder and below,
apart from hidden folders and, outside a `src` folder, the folders a
build writes (`build`, `target`, `out`, `node_modules`): the usual Maven
and Gradle layouts, `src/test/kotlin` and `src/main/kotlin`, of the
project and of modules below it.

A function is a step's implementation when it is annotated with Gauge's
`@Step`: written `@Step` with `import com.thoughtworks.gauge.Step` (or
`import com.thoughtworks.gauge.*`), under another name through
`import com.thoughtworks.gauge.Step as ...`, by its full name
`@com.thoughtworks.gauge.Step`, or inside `@[...]`. It may be in any
class or object, or at top level; whether Gauge's Java runner can run it
is for `gauge run` to say. The annotation's text is read when it is:

- a string, `"..."`, or a raw string, `"""..."""`;
- several texts, which are aliases: `@Step("...", "...")` or
  `@Step(value = ["...", "..."])`;
- texts joined with `+`;
- a `const val` of the project's Kotlin sources, at top level, in an
  object or in a companion object, in the same file or another: alone,
  joined with `+`, or in a string template, `"$NAME ..."` or
  `"${Texts.NAME} ..."`.

A text written any other way, such as a constant of a Java file or a
function call, is not guessed at. The annotation gets a warning in the
Kotlin file, also when the file is not open, that says which part cannot
be read, for example

> This step text cannot be read: JavaTexts.FROM_JAVA is not a const val
> of this project's Kotlin files. Steps that use it will be shown as
> undefined.

and the steps that use that text are shown as undefined in the
specifications. The diagnostics view lists both.

A step function must take as many parameters as each of its texts has,
one for each `<...>`; otherwise Gauge's Java runner fails the step when
it runs it. A function that does not is underlined as an error on its
parameter list, once for each text it does not match, for example

> Parameter count mismatch (found 1 expected 2) with step annotation:
> 'The word <word> has <expectedCount> vowels.'

where found is the function's count and expected the text's. The mark
goes as soon as the function or the text is fixed, saved or not. It is
not given while the parameter list does not parse, as while a parameter
is being typed, nor on a function with a receiver (`fun
String.step(...)`), whose receiver the runner passes as a parameter.
Without Zed's Kotlin extension, Zed gives the helper no Kotlin text:
this mark and the warning above then follow the saved files.

Go to definition on a step opens its Kotlin function. Put the caret on
the step's line: in the rows of a table under the step, as on any other
line that is not a step, it does nothing.

On a step that uses a concept, in a specification or in another
concept, go to definition opens the concept's file at its heading.
When a concept and a Kotlin function have the same step text,
it opens the concept, which is what Gauge runs. Gauge finds concepts in
the saved concept files: save a concept file after adding a concept or
lines above one, or go to definition shows that the step has no
implementation, or lands on the line where the heading was when the
file was last saved.

To find where a step is used, put the caret on its line and choose Find
All References (`alt-shift-f12`, or in the editor's context menu). Zed
lists every use of the step in the specifications and concepts, whatever
its parameters' values: on a step that uses a concept, every use of that
concept, also inside other concepts; on a step with no implementation,
every use of the same text; on a step whose Kotlin or library function
has several texts, the uses of each of them. On a line that is not a
step, nothing is listed. Gauge finds the uses in the saved files: save a
file to have its new steps found, and to have the list show them where
they now are.

The same works from a Kotlin step function: put the caret on the
function's name and choose Find All References. Zed lists the uses of
each of the function's texts, in the specifications and concepts,
together with what Zed's Kotlin extension finds, such as the function's
declaration and its calls from Kotlin. On the function's `@Step`
annotation, the Kotlin extension also lists every `@Step` of the
project, and the declaration of `Step` in Gauge's Java library, which
Zed fails to open. On
a parameter, a type or a line of the function's body, only the Kotlin
extension answers. Zed asks the helper about Kotlin files only when its
Kotlin extension is installed; without it, specifications and concepts
work as before.

Zed also lists a step's uses when go to definition has no place to go
to, as on a step with no implementation or a library step without
sources: when a definition finds nothing, Zed looks for references
instead. Zed's `go_to_definition_fallback` setting, `"none"`, turns that
off.

A step that has neither an implementation nor a concept is underlined as
an error, in specifications and in concepts, and a quick fix writes the
Kotlin function Gauge suggests for it into a Kotlin file ([Creating a
step implementation](#creating-a-step-implementation)). The underline covers
the step's line, not a table under it. Gauge checks the steps of a concept where a
specification uses that concept, so a step in a concept that no
specification uses is not marked. A step is renamed in its uses and its
Kotlin function together ([Renaming a step](#renaming-a-step)).

While a specification holds an error that Gauge finds when it reads the
file, such as a step with no text, a scenario with no step yet or an
error in a table's header, Gauge does not look up the implementations of
its steps: its undefined steps, and those of the concepts that only it
uses, lose their underline until the error is fixed. So while you write,
the file's undefined steps lose their underline each time Enter starts a
step, or a new scenario heading has no step yet, and get it back once
the new step's text is typed. A step with no text,
such as the `* ` that Enter starts after a step, is underlined with
Gauge's error "Step should not be blank"; Enter on a bare `* ` removes
it. A save, which a run does first, takes the blank after the `*` away
([Formatting](#formatting)), and Enter on the lone `*` then neither
removes it nor starts a step: delete it by hand. In a concept that a
specification uses, Gauge also reports the empty
step as having no implementation, and Zed's hover and status bar show
that message; the diagnostics view lists both.

Step texts may hold any characters, such as Japanese, symbols or emoji,
and are found, completed and underlined as English ones are. A step and
its `@Step` text are compared character by character, as Gauge compares
them, with no Unicode normalization. A text can look the same in two
Unicode forms: a kana with a voiced sound mark is one character when
composed and two when decomposed, and text copied from elsewhere may
come in either. A step written in one form and its `@Step` text in the
other are different texts to Gauge: `gauge validate` reports that the
step has no implementation, and Zed underlines it. Gauge's completion
lists a step text as it is written where it is used, so a completion
taken from a specification that has the other form brings that form
along. Write both in the same form, for example by typing the text
instead of pasting it.

Zed asks the helper about Kotlin files as it asks about specifications
(completion, code actions, formatting); apart from Find All References
on a step function, the helper answers that it has nothing to give, so
these come from Zed's Kotlin extension alone.

### Completing a step

Completion in a step lists the steps and concepts of the project: Kotlin
steps with each of their aliases, steps of libraries
([below](#steps-from-libraries)) and the steps the specifications use,
each marked Step or Concept. Gauge takes the steps the specifications
use from the saved files: a step with no function yet that you have just
written, in this file or another, is listed once that file is saved.
Each parameter is shown in angle brackets
by the value a specification gives it, such as `<aeiou>` for `"aeiou"`,
or by its name in the `@Step` text when no specification uses the step.
The list opens as you type the words of a step, and holds the steps whose
text holds what you typed after the `*`, anywhere in it and whatever the
case of its letters; a value typed in quotes stands for any parameter, so
`* The word "gauge" h` finds `The word <word> has <count> vowels.`. Taking
one, with Enter or Tab, puts its text in place of what you typed, keeps
the values you typed, and selects the first parameter still to fill; Tab
moves to the next one. A value you type there that the file already
has, or that no value of the file contains, leaves no list, and Tab
moves on. One that is only part of a longer value opens the list of values
([below](#completing-a-value)): Tab then takes the selected value and
puts the caret after its closing quote. To move on with the list open,
run `editor: next snippet tabstop` from the command palette; Escape
closes the list but also stops Tab from moving to the next parameter,
as after the last one. After the last parameter, Tab indents the step,
as Zed indents a list item; `editor: format` takes the indent out
again. A step
whose last parameter is a table is put in with `"table"` in its place:
delete it, quotes included, and write the table on the lines under the
step.

With the caret in the middle of a step, the list holds only the steps
that also hold what follows the caret, further on, so taking one keeps
all that is on the line, the values after the caret included: with the
caret in front of `word` in `* Remember word "gauge"`, typing `t` lists
the step Remember the word, and Enter gives `* Remember the word
"gauge"`. While what follows the caret is in no step, or the step is
already whole, as after a typo fix, the list stays closed and Enter
breaks the line at the caret: Zed starts the new line with `* `, in front
of what followed the caret.

A step that is not in the list stays as you typed it: once what you
typed is in no step, the list is closed, and Enter starts the next step.
So does Enter after a step typed in full: the list is then empty, even
when a longer step holds what you typed. While what you typed is still part of a step, the list
is open and Enter takes the selected step; press Escape first to keep
your text.

On a step with no text yet, `* `, open the list with `editor: show
completions` (ctrl-space), or type the `*` and take a step from the list
that opens then. On macOS, ctrl-space is also the system's shortcut for
selecting the previous input source, and while that shortcut is on, Zed
does not get the key: run the command from the command palette, or give
`editor::ShowCompletions` another key in Zed's keymap.

### Completing a value

Inside the quotes of a step's parameter, completion lists the values that
the steps of the same file already have in quotes, each marked `static`.
Typing the opening quote opens the list, and what you type after it,
spaces and symbols included, narrows it to the values that contain it,
anywhere and whatever the case of their letters: `/baskets/$` keeps
`/baskets/${basket}` and leaves out `/baskets`, and `13` typed over `12`
does not list `9780141439563`, whose 1 and 3 are apart. When no value is
left, the list closes and Enter does what it does without one. It closes
as well once what you typed is one of the values exactly, also when a
longer value contains it; a value that is only part of a longer one
keeps that one listed. Taking a value, with Enter or Tab, puts it between the
quotes, with the caret after the closing one. Inside a value already
there, open the list with `editor: show completions` (see
[above](#completing-a-step)); it is narrowed by the part of the value
before the caret, and the value taken replaces the whole of it. At the
end of a value that the file has, the command opens no list, as that
value is typed in full. A quote typed in front of a word gets no closing
one; a value taken there is put in with its closing quote, in front of
the word.

Gauge reads the values from the file as last saved: a value typed since
is listed once the file is saved. Values of other files and of table
cells are not listed, and neither is an empty value, `""`.

### Completing a parameter name

Inside the angle brackets of a step's parameter, completion lists the
names that can go there, each marked `dynamic`. In a specification these
are the column headers of the data table under the specification heading
and the names the file's steps already have in angle brackets; in a
concept file, the names in angle brackets of the file's concept headings
and steps. Typing `<` gives `<>` with the caret inside and opens the list,
and what you type after it, spaces and symbols included, narrows it to
the names that have its characters in the same order, whatever their
case. Taking a name, with Enter or Tab, puts it between the
brackets, with the caret after the closing one. Inside a name already
there, open the list with `editor: show completions`; it is narrowed by
the part of the name before the caret, and the name taken replaces the
whole of it. A `<` typed in front of a word gets no `>`; a name taken
there is put in with its `>`, in front of the word.

Gauge reads the names from the file as last saved: a column or a concept
parameter added since is listed once the file is saved. The names are
those of the whole file, in every scenario: a column of a table under a
scenario heading is listed once a step of the file uses it, and not
before. Names of other files are not listed.

### Completing a tag

On a tags line, `Tags:` or `tags:` under a specification or a scenario
heading, completion lists the tags of the project's specifications, each
marked `Tag`. Typing the colon opens the list, and so does a comma after
a tag. A space closes it; type the first letters of a tag to open it
again, narrowed, or open it with `editor: show completions` (see
[above](#completing-a-step)). Taking a tag, with Enter or Tab, puts it
after the colon or the comma with one space before it, as in `Tags:
smoke, slow`. Taken with text after the caret, a tag replaces that text
only when the tag ends with it, as `smoke` does at `smo|ke`; otherwise it
is put at the caret and the text stays. In front of a tag with a comma
after it, Gauge then puts a comma between the two; in front of the
line's last tag, type the comma yourself. A tag typed in full at the
end of the line closes the list, so Enter at the end of `Tags: smoke`
starts a new line. While the list is open, right after the colon or a
comma, Enter takes the selected tag; press Escape first to start a new
line, for example to continue the tags on the next one.

Gauge reads the tags from the files as last saved: a tag typed since is
listed once its file is saved. The list holds every tag of the project,
also those the line already has.

### Steps from libraries

Steps whose `@Step` method is in a library, a JAR on the project's
classpath, are known too, whatever language the library is written in:
they are not marked undefined, and completion offers them. So are those
of a class folder on the classpath outside the project's folder, such as
a module beside it. Class folders inside the project's folder hold the
project's own classes, whose Kotlin sources are read instead; so does a
JAR's class compiled from one of the project's Kotlin sources (the same
file name in the same package), such as a module of the project installed
into the local Maven repository, so its steps are not counted twice.

The helper asks the project's build tool for the classpath, in the
project's folder, with Gauge's plugin for it, through the project's
wrapper (`mvnw`, `gradlew`) when it has one:

- Maven (`pom.xml`): `mvn -q gauge:classpath`, which needs no build and
  works while a specification has an error. When that fails, as it does
  when the project's modules depend on each other, `mvn -q compile
  gauge:classpath`, which compiles the modules' main code first.
- Gradle (`build.gradle`, `build.gradle.kts`): `gradle -q classpath -x
  test`, which builds the project without running its tests.

This takes a few seconds, and is done away from Gauge's answers: the
project's own steps are known at once, and the library steps lose their
undefined mark when the classpath has been read. The helper reads the
`@Step` annotations from the class files, and keeps what it read in your
cache folder (`$XDG_CACHE_HOME/gauge-kotlin-helper` when that is set,
else `~/Library/Caches/gauge-kotlin-helper` on macOS and
`~/.cache/gauge-kotlin-helper` elsewhere), so the next time the project
is opened the build tool is not asked again. It is asked again when a
build file changes, or when a JAR appears beside one on the classpath, as
a new build of a library or its sources JAR does; a JAR that changes is
read again. So after a library gains a step and you build the project,
the step is known without restarting Zed.

When the build tool fails, Zed shows a warning that the classpath could
not be read, with the command and the first lines it printed; the steps
read before stay known, and the build tool is asked again when a build
file changes. A JAR that cannot be read is named in the helper's log,
and the other libraries' steps are known all the same.

Go to definition on a library step opens the step's function in the
library's source when its sources JAR is beside the JAR: Maven keeps one
there after `mvn dependency:sources`, and Gradle keeps the sources it has
downloaded. The source is written, read only, to the cache folder above.
Without a sources JAR, Zed shows a message that names the class and the
JAR the step is in, and lists the step's uses
([Kotlin step implementations](#kotlin-step-implementations)). Maven
does not replace a sources JAR when the library is built again: run
`mvn dependency:sources` again for the new step's source. Renaming a
library step stops with an error that says so, and nothing is changed
([Renaming a step](#renaming-a-step)).

## Files with errors

Zed starts Gauge when the first specification, concept or Kotlin file of
the project is opened. Gauge then checks every specification and concept, and checks
again when one changes, in Zed or on disk, so the others do not have to
be open to be marked. Zed's project panel puts a red cross on the icon of a
file with an error, a yellow triangle on that of a file with only
warnings (such as a Kotlin file with a step text that cannot be read),
and on a folder a dot in the colour of the worst file inside it. Zed's
`project_panel.show_diagnostics` setting chooses which files are
marked: `"all"` (the default), `"errors"` or `"off"`.

Tabs are marked the same way once both of these are set in Zed's
`settings.json`; the mark is drawn on the tab's file icon, which Zed
hides by default:

```json
{
  "tabs": {
    "file_icons": true,
    "show_diagnostics": "all"
  }
}
```

With `"show_diagnostics": "errors"`, a tab is marked only for errors.

## Checking manifest.json

Zed's own JSON language server checks a Gauge project's `manifest.json`
against the manifest schema of JetBrains' Gauge plugin for IntelliJ:
`Language` must be there and be a string, and `Plugins`, when it is
there, a list of strings. A missing `Language` or a field of the wrong
type is underlined as a warning, as the JSON server shows every problem
it finds against a schema. Other fields are left alone, as Gauge leaves
them. Typing the quote of a new field name lists the fields of the
schema the manifest does not have yet.

The schema is given to the `manifest.json` at the root of the folder you
open in Zed when that folder also holds `specs`, as the IntelliJ plugin
decides, and not by `Language`, the field the schema checks. A web app's or a
browser extension's `manifest.json` has no `specs` beside it and is not
checked. No settings are needed.

- A Gauge project in a folder below the one you opened is not checked:
  Zed tells an extension about the opened folder only.
- Zed gives the JSON server its schemas when the server starts. After you
  make the `specs` folder of a new project, run `editor: restart language
  server` in its `manifest.json`.
- Gauge reads a field named in any case, such as `"language"`, but the
  schema names `Language`: a manifest that names its language in another
  case is underlined as missing `Language`, and Gauge runs it.

## Creating a step implementation

On a step that is underlined because it has no implementation,
`editor: toggle code actions` (cmd-.) lists one quick fix for each Kotlin
file that already implements steps, and one for a new file. With several
lines selected, they are for the step on the selection's first line, if
it has no implementation:

- **Create step implementation in StepImplementation.kt** adds a function
  for the step to that file, after its last step function and indented as
  that one is, and opens the file with the caret on the new function's
  name. The file is changed as Zed has it, unsaved changes included, and
  is left unsaved, like any edit.
- **Create step implementation in a new file** writes a new file with a
  class of its own holding the function, and opens it at the function's
  name. The file is `StepImplementation.kt`, or `StepImplementation1.kt`
  and so on when that name is taken, in the folder that holds most of the
  project's step functions and in their package, or in `src/test/kotlin`
  when the project has none yet, and the class is named as the file. It
  is saved at once. No name is asked for: rename the class and the file
  afterwards to give them another.

For `* Pay "5" coins to "Ann" now` the function is:

```kotlin
@Step("Pay <5> coins to <Ann> now")
fun payCoinsToNow(arg0: Any, arg1: Any) {
    throw UnsupportedOperationException("Provide custom implementation")
}
```

The `@Step` text is the step's, with each parameter in angle brackets
named by its value, as Gauge gives it; the names may be changed, as
Gauge matches a step by its words. A `$`, a `"` or a `\` in it is written
with the `\` that a Kotlin string needs in front of it: for `* Return the
order "${order}"` the annotation is `@Step("Return the order
<\${order}>")`, whose text is `Return the order <${order}>`. Zed's Kotlin
extension marks that `\$` with a warning, "An interpolation prefix can
simplify the string": a suggestion on how to write the string, not an
error; the string as written is right, and the step is found. There is
one parameter for each of the step's. The annotation is written as the
file already names it: by its import, else in full. The function's name
is made of the step's words. Japanese words and symbols are left out, as
the helper reads Kotlin with a grammar that takes no Japanese in a name,
and would not find the function; a step with no other word gives
`implementation`. When a function of that class, or of the file's top
level, already has the name, a number is added: `payCoinsToNow1`.

The step is no longer underlined as soon as the function is added, saved
or not, when Zed's Kotlin extension is installed. Without it, Zed gives
the helper no Kotlin text: the step is underlined until the Kotlin file
is saved, and the place of the function is found in the file as last
saved, so save a Kotlin file with unsaved changes before adding a
function to it. Specifications and concepts are not changed, and
their unsaved edits are kept. The list names at most ten files, by name;
a file with no `@Step` function yet is not listed; one whose step text
cannot be read is. When two listed files
have the same name, their paths from the project's folder tell them
apart. Nothing is offered for a step with no text.

## Creating a concept

The same list goes on with one quick fix for each concept file of the
project, at most ten and named as the Kotlin files are, and one for a
new file:

- **Create concept in vowels.cpt** adds a concept heading made from the
  step to the end of that file, after a blank line, with a first step
  under it for you to write, and opens the file with the caret on that
  step. The file is left unsaved, like any edit.
- **Create concept in a new file** writes `concept1.cpt`, or
  `concept2.cpt` and so on when that name is taken, next to the file the
  step is in, holding only the heading and its first step, and opens it
  in the same way. It is saved at once.

For `* Pay "5" coins to "Ann" now` the concept begins:

```
# Pay <arg0> coins to <arg1> now
* 
```

The heading is the step's text with each parameter named `<arg0>`,
`<arg1>` and so on, as Gauge gives it; the names may be changed. The step
is no longer underlined as soon as the heading is added, saved or not.
The empty step under it is underlined as blank until you write it.

Gauge adds the heading to the concept file as it is on disk. When the
file has unsaved changes in Zed, the heading goes after the text as Zed
has it instead, so those changes are kept. Blank lines and spaces at the
end of the file are replaced by the blank line before the heading, as
Gauge does.

## Extracting a concept

Select steps in a specification, from anywhere on the first to anywhere
on the last, and `editor: toggle code actions` (cmd-.) offers to move
them into a new concept:

- **Extract concept into vowels.cpt**, one for each concept file of the
  project, at most ten and named as above, adds the concept at the end
  of that file.
- **Extract concept into a new file** puts it in `concept1.cpt`, or
  `concept2.cpt` and so on when that name is taken, next to the
  specification.

Gauge itself extracts them, as it did for its IntelliJ plugin: the
selected steps, with their tables, go under a new concept heading, and
one step that uses the concept takes their place. Other places that use
the same steps are left as they are. Both files are saved at once, and
the caret is put on the new step. Selecting

```
* Vowels in English language are "aeiou".
* The word <word> has <count> vowels.
```

in a scenario whose table has the columns `word` and `count` adds

```
# New concept <word> <count>
* Vowels in English language are "aeiou".
* The word <word> has <count> vowels.
```

to the concept file, and leaves `* New concept <word> <count>` in the
specification. The concept is named `New concept`, or `New concept 2` and
so on when Gauge already has that one, followed by each `<parameter>` its
steps use. Name it with `editor: rename` (F2) on the new step: Gauge
renames the concept's heading with it ([Renaming a step](#renaming-a-step)).

Each line selected must be a step, a row of a step's table, or blank:
nothing is offered for a selection with a heading, a comment or tags in
it, for a step with a multi-line parameter (`"""`), or for the caret
alone. Nothing is offered in a concept file either: Gauge (1.6.38) cannot
extract from one.

Gauge reads the specification and the concept file from disk, so the
action is refused with a message while Zed holds either of them with
unsaved changes: save it first. Other files may have unsaved changes;
Gauge neither reads nor changes them.

Gauge writes the specification back with LF line ends, also one that had
CRLF. In a concept file with CRLF line ends, Gauge keeps the lines that
were there and adds the concept with LF ones, so the file then has both.
Each extraction adds to `logs/api.log` in the project, the log of the
Gauge process that extracts, next to the `lsp.log` of Gauge's language
server.

## Changing a parameter

With the caret inside a parameter of a step in a specification or a
concept file, `editor: toggle code actions` (cmd-.) offers to turn it
into the other kind:

- **Convert to Dynamic Parameter** turns `"gauge"` into `<gauge>`. It is
  offered in a concept heading too, where Gauge allows only `<...>`.
- **Convert to Static Parameter** turns `<word>` into `"word"`. It is not
  offered in a concept heading, where `<word>` names one of the
  concept's parameters. A special parameter such as `<file:notes.txt>`
  becomes the plain text `"file:notes.txt"`.

The caret may be anywhere from right before the opening quote or `<` to
right after the closing one, and a selection may be used if it lies
within them. Only the quotes or the angle brackets are replaced: the
text between them stays as you wrote it, and so does the caret, except
when it stood right before a quote or an angle bracket: Zed then puts it
after the new one, a column further on. The text is not selected
afterwards. The change is unsaved like any edit. Nothing is offered for
a parameter whose closing quote or `>` is missing, or for one in a
table, a comment, or a specification or scenario heading.

## Renaming a step

With the caret on a step in a specification or a concept file, `editor:
rename` (F2) opens the whole step for editing, as it is written, below
its line. Change it and press Enter. Gauge renames the step everywhere:
every use in the project's specifications and concepts, whatever its
values, and the `@Step` text of the Kotlin function that implements it,
or the heading of the concept it uses (below). Zed then shows the
changed lines of every file in one tab, `Rename: ...`. The files are
changed but not saved: `workspace: save all` (cmd-alt-s)
saves them.

The values in the new text say where each parameter goes: Gauge matches
each value to the old step's by its text. Renaming
`* The word "gauge" has "3" vowels.` to
`"3" vowels are in the word "gauge".` swaps the two parameters: every use
keeps its own values in the new order (`* <count> vowels are in the word
<word>.` in a concept), and the function gets its two parameters swapped
and the new text, with its own names for the parameters:
`@Step("The word <word> has <expectedCount> vowels.")` becomes
`@Step("<expectedCount> vowels are in the word <word>.")`. A value the old
step did not have
adds a parameter: every use gets the value as you wrote it, and the
function gets `argName: Any`, named after the value. A value left out
removes the parameter from every use and from the function. The
function's other parameters stay as they are written, and its list is
not touched when their order stays. When two values of the step are the
same, Gauge cannot tell which parameter goes where, and the rename stops:
make them different first.

Gauge writes each step it changes as it formats a step: with one space
after `*`, and with a table under the step aligned and set off by an
empty line. A `@Step` text written as literals joined with `+` becomes one
literal, and a raw string stays raw when the new text can be one.

The rename stops with a message that says why, and nothing changes, for:

- a step whose function has several texts (aliases);
- a step implemented in a library, or by more than one function;
- a new text that another function already implements;
- a step whose `@Step` text uses a constant or a string template, which
  other steps may share: change that text by hand;
- a step whose function's parameters are not as many as its text's;
- a step with two equal values (above).

While a specification or a concept open in Zed has unsaved changes, F2
on a step opens no field and a message names the files to save first:
Gauge reads every file it changes from disk. A rename leaves the files
it changed unsaved, so save them before the next one.

F2 on a step that uses a concept renames the concept: Gauge changes its
heading and every use of it, in specifications and in other concepts,
and no Kotlin file. F2 on the concept's heading itself, or on anything
that is not a step, does nothing. In Kotlin files F2 is Zed's Kotlin
rename, if the Kotlin extension is installed.

The function is found in the Kotlin file as Zed has it, unsaved changes
included, when Zed's Kotlin extension is installed, and the uses are
then no longer underlined as soon as the rename is done. Without it, the
function is found in the file as last saved, so save Kotlin files before
renaming, and the uses are underlined until the Kotlin file is saved.

## Formatting

`editor: format` (`cmd-shift-i`) in a specification or concept formats it
as `gauge format` does: Gauge's own formatter, run by its language server
on the text in the editor, unsaved changes included. It aligns and
indents tables, writes headings underlined with `===` or `---` as `#`
and `##`, starts each step at the beginning of its line, writes `Tags:`
as `tags:`, puts a blank line between a step and its table, and removes
blanks at line ends. The result is an unsaved change like any edit: save
to write it, or `editor: undo` to take it back. Gauge aligns a table by
counting characters, not by how wide they are drawn, so a table that
holds emoji or other wide characters, such as Chinese or Japanese, does
not line up in Zed.

Gauge does not format a file it cannot parse. The file is left as it
is, and Zed shows Gauge's message at the bottom right for five seconds
([The Gauge executable](#the-gauge-executable) says how to keep it
open), for example:

> failed to format /path/to/specs/example.spec. Fix all the problems first

The underlined lines say what to fix.

Saving does not format unless Zed's `format_on_save` is on for these
files, and Zed (1.30) has it off unless you turn it on. A save does to a
specification or concept what Zed does to any file
(the settings `remove_trailing_whitespace_on_save` and
`ensure_final_newline_on_save`): it removes blanks at line ends, the
caret's line included, so a save right after Enter has started a step
leaves the `*` without the blank after it; and it removes blank lines at
the end of the file, leaving one line break. Zed does the same before
`editor: format`, also on a file that Gauge does not format, so a file
that ends in blank lines comes out with none, where `gauge format` keeps
one. To have Zed change nothing but what Gauge formats, turn both off for
Gauge's files in Zed's `settings.json`:

```json
{
  "languages": {
    "Gauge Specification": {
      "remove_trailing_whitespace_on_save": false,
      "ensure_final_newline_on_save": false
    },
    "Gauge Concept": {
      "remove_trailing_whitespace_on_save": false,
      "ensure_final_newline_on_save": false
    }
  }
}
```

To format on every save, set `"format_on_save": "on"` in the same two
places. A file that Gauge cannot parse is then saved unformatted, and
Gauge's message is shown at each save. If you have turned
`format_on_save` on for every language, set it to `"off"` in those two
places to format Gauge's files only when you ask.

## Folding

A specification folds in three kinds of part: its own part, from its
heading to its first scenario; each scenario; and its teardown, from the
`___` line. A concept file folds each concept. The heading (with its
underline, for an underlined heading) stays in sight, and so do the blank
lines after the part. Fold with the arrow in the gutter beside the
heading, which Zed shows while the pointer is over the gutter or the caret
is on that line, or with `editor: fold` (cmd-alt-[) anywhere in the part.
A part with nothing but blank lines after its heading does not fold, so a
specification whose first scenario comes right after its heading has no
arrow of its own.

Zed (1.30) folds by indentation, which in a specification finds only
tables indented under their steps, unless a language server gives it
folding ranges, and it
asks for them only where its `document_folding_ranges` setting is on. It
is off unless you turn it on, so turn it on for Gauge's files in Zed's
`settings.json`:

```json
{
  "languages": {
    "Gauge Specification": { "document_folding_ranges": "on" },
    "Gauge Concept": { "document_folding_ranges": "on" }
  }
}
```

The helper gives the ranges, from the text as you type it, saved or not,
when Zed asks for them, which it does not always do when a file opens
([Known limits](#known-limits)). In a file it gives ranges for,
Zed no longer folds by indentation, as it does with the setting off, for
example a table indented under its step.

## Running specifications

The run button in the gutter beside a specification's heading runs that
specification, and the one beside a scenario's heading runs that scenario
alone. A click on it opens a menu of the run and, under it, the same run
as a debug session ([below](#debugging)), as Zed does for its own
languages with a debugger; the run is the first entry. The headings have
one whether they are written with `#` and `##` or underlined; concept
files have none. The buttons are in every
specification, also one outside a Gauge project, where the run stops at
once and says so. After a run from a button, or from `editor: spawn
nearest task`, Zed shows a check mark in the button's place when Gauge
ended with success, and a cross when the run failed or did not start.
A mark is the result of the last run started from that button or with
that command, and only of that run: a run from the task list, "Gauge:
rerun failed" included, or from the menu that
`editor: toggle code actions` (cmd-.) opens on a heading, leaves the
marks as they were, and an edit of the file takes them all away. So after runs of both kinds the marks do
not tell which scenarios pass now: a check mark can be from a run
before a later one failed that scenario.
Gauge's own code lenses that run or debug ("Run Spec", "Run Scenario"
and the like), whose commands Zed cannot carry out, are left out, also
with Zed's `code_lens` setting turned on: the buttons take their place,
and debug from their menu ([below](#debugging)).
`editor: spawn nearest task` runs the scenario the caret is in, or
the specification when the caret is in none of its scenarios. Both runs
are in the task list (`task: spawn`) while a specification is open:
"Gauge: run" and the file's path runs the specification, and "Gauge: run
scenario at cursor" runs `gauge run <file>:<line>` with the caret's line,
from which Gauge runs the scenario that holds that line, or no scenario
when none does. Three more entries there run more than one specification:

- "Gauge: run directory of this file" runs `gauge run <folder>` with the
  file's folder: Gauge runs every specification in that folder and in the
  folders below it.
- "Gauge: run all specifications" runs `gauge run` with no specification:
  Gauge runs the folders that `gauge_specs_dir` names in the project's
  `env/default/default.properties` (separated by commas), or `specs` when
  it names none.
- "Gauge: run every specification in parallel" runs `gauge run
  --parallel`: the same specifications in several streams at once, one
  for each processor core of the computer. Gauge starts no more streams
  than it has specifications to hand out, and hands out a specification
  with a data table once for each row. Each stream is a runner of its
  own that takes the next specification when it is done with one. The
  heading of each specification and scenario in the output starts with
  the stream that ran it, such as `[runner:  2]`; the rows of a data
  table, printed above the scenario that ran with them, do not, nor do
  the lines Gauge prints before the streams start and after they end,
  such as the counts. Gauge prints no ✔ or ✘ for the steps of a parallel
  run, only the headings. A step that failed is printed as in any run,
  with `Failed Step:`, `Specification:`, `Error Message:` and the stack
  trace, but as the streams print at the same time, lines of another
  stream can come between it and its scenario's heading.

One more entry, "Gauge: rerun failed", runs `gauge run --failed`: Gauge
runs again only what failed in the project's last run, however that run
was started, with the options it had, such as `--tags` or `--parallel`.
Gauge keeps each failed scenario as its file and the line of its
heading, so after lines are added or removed above a failed scenario
the rerun runs whichever scenario now holds that line, or nothing when
none does, and can then succeed without running the scenario that
failed. A scenario run once for each row of a data table, the
specification's or the scenario's own, is kept as failed only when the
last row it ran with failed: when a row failed and a later row passed,
Gauge keeps no failure for it. When Gauge keeps none from the last run,
it says "No failed tests found." and the task fails, also after that
run failed.

While a concept file is open, the task list has "Gauge: run all
specifications", "Gauge: run every specification in parallel" and
"Gauge: rerun failed" too. Zed offers an extension's tasks only while a
file of the extension's languages is open, and a Kotlin file is of Zed's
Kotlin extension: with one open, the task list has none of these
entries. There, `task: rerun` (cmd-alt-r) saves the edited files and
runs the last task again, with the same file and line, such as after a
step's implementation was fixed. A task of your own in `.zed/tasks.json`
([below](#running-with-options)) is offered with any file open.

Zed gives a task only the open file, not the files marked in the project
panel, so several files marked there cannot be run together.

Zed saves every edited file first, so the run reads what the editor
shows, and runs it as a task in its terminal.

The terminal shows Gauge's output as Gauge prints it, in its colours:
the specification's heading, each scenario's heading with a ✔ or ✘ for
each step it ran (in a concept, for each step inside the concept; a
parallel run prints none, [above](#running-specifications)), and
under a step that failed, the step (`Failed Step:`), the specification
and the step's line in it (`Specification: specs/login.spec:12`), the
error (`Error Message:`) and the stack trace. When a scenario failed,
Zed then adds the line
``Task `Gauge: run …` finished with exit code: 1``
and the terminal's tab shows a cross. Cmd-click a file with a line in
the output, such as `specs/login.spec:12` or, in the stack trace,
`LoginSteps.kt:23`, to open that file at that line. A stack trace names
only the file, so with two files of that name in the folder open in Zed,
Zed opens the first it finds.

A scenario that Gauge skips, because one of its steps has no
implementation, does not fail the run: Gauge ends with success, and
`gauge run` has no option to fail on a skipped scenario. Zed then shows
a check mark on the terminal's tab, and on the run button when the run
started there, also when nothing ran (`Scenarios: 0 executed … 1
skipped`). Read the counts at the end: a check mark does not say that
every scenario ran.

For such a step Gauge prints, before the run, a `[ValidationError]`
line with its file and line, and under "Add the following missing
implementations to fix `Step implementation not found` errors." a stub
in Java (`@Step("...")`, `public void ...(Object arg0)`), also in a
Kotlin project: that is Gauge's own suggestion, from its Java runner.
The quick fix "Create step implementation"
([above](#creating-a-step-implementation)) writes the step as a Kotlin
function.

When the step that failed is inside a concept, `Failed Step:` is that
step as the concept file writes it, such as
`The word <word> has <count> vowels.`, and `Specification:` names the
specification with no line: Gauge prints none for a step inside a
concept. The scenario's heading above it, and the Kotlin file and line
in the stack trace, say where it failed.

Zed has no view for test results and an extension cannot add one, so a
run's results are not shown as a tree of specifications and scenarios
with their times: the terminal's output is the result. It lists the
specifications and scenarios in the order they ran, a scenario of a
specification with a data table once for each row, under that row, and
ends with how many specifications and scenarios were executed, passed,
failed and skipped, and the time the whole run took
(`Total time taken:`). A hook that failed prints only its error and
stack trace where it ran, such as under the scenario's heading for a
`@BeforeScenario` function, with no ✘ and no `Failed Step:` or
`Specification:` line; the stack trace names the hook's file and line.
When the project's `manifest.json` lists `html-report` among its
`Plugins`, Gauge also writes an HTML report and prints its path before
the counts (`Successfully generated html-report to => …`); the report
gives the time of each specification and scenario and names a hook that
failed (`Before Scenario Failed:`).

For another number of streams, select the parallel entry in the task
list and press `tab`: its command takes the place of the search text.
Add `-n` and the number, as in `gauge-kotlin-helper run --parallel -n 2`,
and press `alt-enter` ("Spawn Oneshot"; `enter` does nothing there). Zed
runs such a command in the folder open in Zed and without saving edited
files first, and lists it first in the task list afterwards. A task of
your own keeps the number ([Running with options](#running-with-options)).

Gauge's Java runner compiles only Java sources and does not see the
classes your build tool compiles, so a plain `gauge run` skips every
Kotlin step. Each run therefore goes through the helper,
`gauge-kotlin-helper run <arguments>`, which works in the folder of the
Gauge project's `manifest.json`, the nearest one above the file, also
when the folder open in Zed holds more than the project. There it:

1. Compiles the test sources and prints their classpath, with the
   project's build tool and Gauge's plugin for it, through the project's
   wrapper (`mvnw`, `gradlew`) when it has one:
   - Maven (`pom.xml`): `mvn -q test-compile gauge:classpath
     -DspecsDir=pom.xml`
   - Gradle (`build.gradle`, `build.gradle.kts`):
     `gradle -q testClasses classpath -x test`

   The terminal shows the command and what the build tool prints, such
   as warnings, except the classpath itself. When the build fails, as it
   does on a compile error in a Kotlin file, the terminal shows the build
   tool's errors and says that Gauge was not started.

   Gauge checks the specifications it runs itself, and skips a scenario
   with a step that has no implementation. A Maven build that checks them
   too, with Gauge's `gauge:validate` bound to it, would stop every run
   while any specification of the project has an error, also one the run
   leaves out, and Maven cannot leave out a goal the project binds. So
   the build is given `pom.xml`, which holds no specification, as the
   specifications to check (`-DspecsDir=pom.xml`). It checks none, and
   says so: `No specifications found in <project>/pom.xml.` takes the
   place of `No errors found.` in the output. A concept file that Gauge
   cannot read still stops the build, as it would stop Gauge.
2. Runs `gauge run <arguments>`, shown in the terminal, with that
   classpath in the environment variable `gauge_custom_classpath`, where
   Gauge's Java runner takes it from. The task ends with Gauge's own
   result and exit code.

A project with neither a `pom.xml` nor a Gradle build file is not built,
and `gauge run` runs alone.

The run takes `gauge-kotlin-helper`, `gauge`, the build tool and
`GAUGE_HOME` from the environment Zed gives a task: the one it read from
your shell for the project, in an interactive shell that runs your
startup files again. A variable your shell sets, such as `PATH`, keeps
your shell's value there even when Zed's `terminal.env` setting names
it. Zed's settings for the language server do not apply
([below](#gauges-home)).

### Running with options

Gauge's options for a run, such as an environment or tags, go in a task
of your own in the project's `.zed/tasks.json`. `zed: open project
tasks` opens that file, filled with an example task of Zed's when it is
new. This file runs the scenarios tagged `slow` with the properties of
`env/staging`:

```json
[
  {
    "label": "Gauge: run slow scenarios on staging",
    "command": "gauge-kotlin-helper run --tags slow --env staging",
    "save": "all"
  }
]
```

It can replace Zed's example; to keep the tasks a file has, add the part
in braces to their list. The task list (`task: spawn`) offers the task
for every file of the project, beside the extension's entries. What
follows `run` is given to `gauge run` as it is (`gauge run --help` lists
every option):

- `--env <name>`: the environment, a folder in `env/` whose properties
  are laid over those of `env/default`.
- `--tags <expression>`: only the scenarios whose tags, together with
  their specification's, match the expression. One with spaces or `&`,
  `|`, `!` goes in single quotes: `--tags 'slow & !wip'`.
- `--table-rows <rows>`: only these rows of a specification's data
  table, such as `2`, `1-3` or `1,3`.
- `--parallel -n <number>`: the specifications in at most that many
  streams at once.
- After the options, the specifications or folders to run, as paths
  from the Gauge project's folder (`specs/login.spec`, or
  `specs/login.spec:12` for the scenario on that line), or the open file:
  `"command": "gauge-kotlin-helper run --env staging \"$ZED_FILE\""`.
  With none, Gauge runs the folders that `gauge_specs_dir` names.

Environment variables for the run go in the task's `"env"`, such as
`"env": {"greeting": "hello"}`; Gauge keeps such a variable over a
property of the same name.

The task starts in the folder open in Zed. When the Gauge project is a
folder below it, name that folder in the task's `"cwd"`, such as
`"cwd": "$ZED_WORKTREE_ROOT/acceptance"`.

## Debugging

Each run in the task list, but the one in parallel and the rerun of
failures (see the limits below), can also be debugged, as with
Debug instead of Run in IntelliJ: Zed's debugger
stops at the breakpoints in your Kotlin step implementations and shows
the stack and the variables there.

1. Set a breakpoint on a line of a step implementation:
   `editor: toggle breakpoint` (F9) with the caret on it, or a click left
   of the line number.
2. In a specification, start the run as a debug session from a
   heading's menu: a click on the run button beside the heading, or
   `editor: toggle code actions` (cmd-.) with the caret on the heading,
   lists the heading's run twice, as it is and after "debug:", as in
   "debug: Gauge: run scenario at cursor". The "debug:" entry debugs
   that heading's scenario or specification.

   `debugger: start` (F4) lists the run tasks under Debug too: "Gauge:
   run" and the file's path, "Gauge: run scenario at cursor", "Gauge: run
   directory of this file", "Gauge: run all specifications", and tasks of
   your own that run `gauge-kotlin-helper run`
   ([above](#running-with-options)). It does not always offer the run you
   want. Zed leaves out a task that has already run with the same
   values, such as the same file and, for "Gauge: run scenario at
   cursor", the same line: after a run, as from a heading's run button,
   that run has no debug entry there. And an entry listed first, as
   debugged recently, keeps the file and line it was first debugged
   with: it debugs that scenario again, not the one at the caret. The
   heading's menu has neither of these.

The project is compiled as for a run, and `gauge run` starts with the
same arguments, with a free port in `GAUGE_DEBUG_OPTS`: Gauge's Java
runner then starts its JVM waiting for a debugger on that port, and the
debugger attaches to it. What the build tool and Gauge print goes to the
debugger's Console, where the session ends with Gauge's summary.
`debugger: stop` (shift-F5) ends Gauge and its runner at once, and
`debugger: continue` (F5) runs on to the next breakpoint.

The debugger of the JVM is the
[Kotlin debug adapter](https://github.com/fwcd/kotlin-debug-adapter)
0.4.4 (MIT License), between Zed and the runner through the helper's
`debug` command. The extension downloads it from GitHub (8.7 MB) into its
folder the first time you debug. It runs on the Java of your login shell
(`JAVA_HOME`, or `java` on `PATH`), as Gauge's runner does.

Limits of debugging:

- A debug session does not save edited files first, as a run does: save
  before you debug, or the build and Gauge read what is on disk.
- A breakpoint stops in the class or object named after its file: the
  debug adapter finds the class from the file's path below `kotlin/` or
  `java/` and its name, as `example.StepImplementation` for
  `src/test/kotlin/example/StepImplementation.kt`. One in another class
  or object of the file, such as an `object Shop` in `ShopSteps.kt`,
  does not stop, nor does one in a file whose package differs from its
  folders.
- The run in parallel has none: a debugged run is one stream.
- "Gauge: rerun failed" has none either, nor a task of your own that
  runs `--failed` or `--repeat`: Gauge then takes the options of the last
  run, `--parallel` among them, and the runner of each stream would wait
  for the debugger on the same port. To debug a scenario that failed,
  use the "debug:" entry of its heading's menu.

## Previewing a file

"Gauge: preview this file" in the task list (`task: spawn`), while a
specification or concept is open, opens the file as an HTML page in
your default browser. It saves the file and runs `gauge docs spectacle`
with it in the Gauge project's folder: Gauge's Spectacle plugin makes
the page from the file's Markdown as written, so a concept's steps are
not expanded where a specification uses it.

When Gauge lists no Spectacle among its plugins, the task opens
nothing, stays open and ends with:

> The page was not made: Gauge's Spectacle plugin is not installed. To
> install it, run the task "Gauge: install spectacle", then preview
> again.

"Gauge: install spectacle" in the task list runs
`gauge install spectacle --dir /`, which installs Spectacle into the
Gauge home the preview uses; with `--dir /` Gauge works outside the
project, so it does not also add Spectacle to the project's
`manifest.json`, as `gauge install` run in a project does. Its terminal
stays open with what Gauge printed.

The page is written to the helper's cache folder
([above](#steps-from-libraries)), below `previews/`, and opened with
`open` (`xdg-open` other than on macOS). It is the file as it was at
the preview: reloading it in the browser does not read the file again,
running the task again does. The task's terminal opens in the
background and closes when the page has been opened; when Gauge or
Spectacle fails, it stays open with what they printed. The preview
takes `gauge-kotlin-helper`, `gauge` and `GAUGE_HOME` from the
environment Zed gives a task, as a run does
([above](#running-specifications)).

## Where Gauge's tools are found

When Zed opens a project, it starts your login shell in the project
directory, as an interactive shell, and reads its environment, also when
Zed is not started from a terminal; a project opened with the `zed` command
uses that terminal's environment instead. The extension starts the helper
with this environment, and the helper starts `gauge daemon --lsp` with it,
so Gauge finds its tools there:

- `gauge-kotlin-helper`: on the `PATH`.
- `gauge`: the executable named in Zed's settings, else `gauge` on the
  `PATH` (see below).
- Gauge's home, which holds its plugins and configuration: the folder
  named in Zed's settings, else `GAUGE_HOME`, else `~/.gauge` (see
  below).

Tools that set these per directory, such as mise, asdf or direnv, work
when your shell's startup files activate them. Gauge's daemon starts the
helper as its runner (see above), not Gauge's Java runner, so Java is
not needed for what Zed shows. The build tool, `mvn` or `gradle` on the
`PATH` unless the project has a wrapper, is needed to know the steps of
the project's libraries ([above](#steps-from-libraries)); both are needed
to run specifications. After changing your shell's startup files, quit and
reopen Zed: Zed reads the environment when it opens the project.

### The Gauge executable

To use a `gauge` that is not on the `PATH`, give its full path in Zed's
`settings.json`:

```json
{
  "lsp": {
    "gauge": {
      "settings": {
        "gauge_path": "/opt/homebrew/bin/gauge"
      }
    }
  }
}
```

A leading `~` stands for your home folder. A relative path is taken from
the Gauge project's folder, the one that holds `manifest.json`, and a bare
name such as `gauge` is looked up on the `PATH`; an empty one counts as
none. Do not use `lsp.gauge.binary.path` for this: that one replaces
`gauge-kotlin-helper` itself. To apply a change, see
[Changing a setting](#changing-a-setting).

When `gauge` cannot be started, Zed shows the reason as an error message
from Gauge, at the bottom right, when the first specification, concept
or Kotlin file of the project opens, for example:

> Could not find executable `gauge` in `PATH`. Please make sure Gauge is
> installed. If Gauge is installed then set the Gauge executable path in
> Zed's settings as `lsp.gauge.settings.gauge_path`.

Zed closes such a message after five seconds unless you change
`global_lsp_settings.notifications.dismiss_timeout_ms` (`0` keeps it
open). When the folder you opened is the Gauge project, the status bar
then keeps "Failed to run gauge. Click to show error.", and clicking it
opens the error with the same text; when the project is in a folder below the one you
opened, only the message tells you, and its log
(`logs/gauge-kotlin-helper.log`) keeps the text.

When the helper starts, it asks Gauge for its version
(`gauge --version --machine-readable`). When Gauge is older than 0.9.0,
the first version with a language server, Zed shows an error message in
the same place, and the log keeps it too:

> Unsupported Gauge version '0.8.5'. This version of the Gauge for Kotlin
> extension only works with Gauge version >= 0.9.0.

The helper starts Gauge's daemon all the same. After updating Gauge, quit
and reopen Zed.

When the daemon exits with an error while the project is open, after
printing something, Zed shows an error message in the same place with what
it printed, ready to be reported to
[Gauge's issues](https://github.com/getgauge/gauge/issues): the exit code,
the printed lines (the last hundred; lines starting with `[DEPRECATED]` are
left out) and the versions of Zed, this extension and Gauge. The copy
button at the top right of the message copies it as Markdown, to paste
into an issue. What the daemon prints is its standard error, any text on
its output that is not the language server protocol, and the error it
logged to Zed just before it exited: on an error it cannot go on from,
Gauge logs "An error occurred. Refer lsp.log for more details." and the
details are in `logs/lsp.log` in the project. A daemon that had started
is then started again as above. A report that reads as the last one is
not shown again until Gauge has been running for ten seconds in between.

When Gauge stops before it has started and prints nothing, as it does on
a broken `env` file, Zed shows an error message such as:

> Gauge stopped before it started: `gauge daemon --lsp` exited with code 1
> in `/path/to/project`. Its log, `logs/lsp.log` in that folder, may say
> why.

After fixing the cause, quit and reopen Zed.

### Gauge's home

Gauge keeps its plugins and configuration in its home: the folder in the
environment variable `GAUGE_HOME`, else `~/.gauge`. To give Gauge's
language server another one, name it in Zed's `settings.json`, beside
`gauge_path` if you set that too:

```json
{
  "lsp": {
    "gauge": {
      "settings": {
        "gauge_home": "/Users/Shared/gauge"
      }
    }
  }
}
```

A leading `~` stands for your home folder, and a relative path is taken
from the Gauge project's folder, the one that holds `manifest.json`; an
empty one counts as none. It takes the place of the `GAUGE_HOME` of your
shell for the helper and every Gauge it starts, and the daemon gets that
home's configuration and plugins, with the helper in place of the Java
runner ([above](#kotlin-step-implementations)).

When the folder does not exist, Zed shows an error message that names it,
at the bottom right, when the first specification, concept or Kotlin
file of the project opens, for example:

> Cannot use the Gauge home `/Users/you/gauge-home` set as
> `lsp.gauge.settings.gauge_home` in Zed's settings: No such file or
> directory (os error 2). Gauge uses `/Users/you/.gauge` instead.

The folder is not made. The language server then works as if the setting
were not there, with the `GAUGE_HOME` of your shell, else `~/.gauge`.

Both settings, `gauge_path` and `gauge_home`, are for the language server
alone: Zed's tasks cannot read them. A `gauge` command run in Zed's
terminal or from a task is the `gauge` on that terminal's `PATH`, with
that terminal's `GAUGE_HOME`, as in any other terminal.

### Changing a setting

Zed reads `gauge_path` and `gauge_home` when it starts the language
server, and does not start it again when they change. After changing
either, run `editor: restart language server` with a specification or
concept open: the helper starts again with the new setting. This also
holds after Gauge could not be started, while the status bar shows
"Failed to run gauge": once `gauge_path` names a Gauge that runs, the
same command starts it.

## Snippets

Type a colon and a snippet's name, such as `:table:3`, and accept it in
the completion menu; a colon alone lists them all. The names start with a
colon so that the ordinary words of a step or a comment do not bring up a
snippet. A value in quotes that starts with a colon does, while what you
have typed of it matches a snippet's name (`":t` matches `:table:1`):
Enter or Tab would then put the snippet inside the quotes. The first
placeholder is selected, so typing replaces it; Tab moves to the next
one, and after the last one to the end of the snippet. While a list of
steps is open in a placeholder, Tab takes the selected step instead:
run `editor: next snippet tabstop` from the command palette to move on.
Escape closes the list but also stops Tab from moving to the next
placeholder.

To start a new specification or concept file, select the `specs` folder in
the project panel, choose New File, give the file a `.spec` or `.cpt`
name, and type `:specfile` or `:cptfile` in it. With nothing selected, New
File puts the file in the project's root, where Gauge does not read it:
Gauge reads the folder named by `gauge_specs_dir` in
`env/default/default.properties`, `specs` unless changed.

In a specification:

| Name | Inserts |
| --- | --- |
| `:specfile` | a new specification: its heading, two lines on the format, a scenario heading and one step |
| `:spec` | a specification heading over a line of `=` |
| `:sce` | a scenario heading over a line of `-` |
| `:table:1` to `:table:6` | a table of 1 to 6 columns, a header and two rows, from the next line on: type it after a space at the end of a step, or on the line under it |

In a concept file:

| Name | Inserts |
| --- | --- |
| `:cptfile` | a new concept file: a line on the format, a concept heading and two steps |
| `:spec` | a concept heading over a line of `=` |
| `:table:1` to `:table:6` | a table of 1 to 6 columns, a header and two rows, from the next line on: type it after a space at the end of a step, or on the line under it |

## The helper's log

The helper writes `logs/gauge-kotlin-helper.log` in the Gauge project's
folder, next to Gauge's own logs (Gauge's project template already keeps `logs/`
out of git). Each line holds the time in UTC, the helper's process id, and
an event or a message with its direction: `zed -> gauge` or
`gauge -> zed`, and `helper -> gauge`, `gauge -> helper` and
`helper -> zed` for what the helper sends itself or changes: when it
starts the daemon again; for a completion in a step, which it narrows to
the steps that hold what you typed ([above](#completing-a-step)), and
for an error answer to a completion, which it gives Zed as an empty list;
for a list of a parameter's values, which it narrows to the values that
contain what you typed, and a list of names that holds an empty one,
which it leaves out ([above](#completing-a-value));
for a list of tags asked for right after the colon, where Zed would
filter the tags by `Tags:` and show none, so the helper makes each tag
match it;
for a completion on a line with characters
outside ASCII, where Gauge counts a column in bytes and Zed in UTF-16
code units, so the helper gives each the columns in its own count;
for a diagnostic Gauge ends on line -1, which Zed would refuse together
with the file's other diagnostics, so the helper ends it on the line it
starts on;
for the diagnostic of a step with no implementation, which holds the
Kotlin function Gauge suggests as its code, so the helper moves the
function where Zed does not show it, and for a code action request,
which gives Gauge the function back, with only the diagnostics on the
line where the selection starts; and for a specification's code lenses,
whose run and debug lenses it leaves out
([above](#running-specifications)). A
message longer than 500 bytes is cut there and ends with its full length, such
as `... (1116 bytes)`. An answer to one of Zed's requests ends with the
time the request waited for it, such as `(answered in 3 ms)`.

When the folder you opened is above the Gauge project, two helpers write
to the project's log, each with its own process id: the one Zed started
in the opened folder, which says when it started the project's own
helper and what it gave Zed, and the project's own helper, which runs
the daemon and logs the messages.

The helper that serves as Gauge's runner logs to the same file, with its
own process id: how many Kotlin files and step texts it read at the
start, and each of the daemon's questions with its answer, such as
`runner: GetStepName "The word {} has {} vowels.": ... (answered in 0 ms)`.

Lines that start with `classpath:` and `library steps:` say what the
build tool was asked and how long it took, such as ``classpath: `mvn -q
gauge:classpath` gave 27 entries in 926 ms``, how many library steps
were read, why the build tool was asked again or that it was not, and
which JAR could not be read.

When the log reaches 10 MB, the helper renames it to
`gauge-kotlin-helper.log.old`, replacing the one renamed before, and
starts a new one, so the two never hold more than 20 MB.

## Colours

Zed colours a token by the name its language gives it, and the theme
decides the colour of each name. Every kind of token in a specification
or a concept, apart from a heading Gauge ignores, has a name of its own,
so you can colour one kind without touching the others or other
languages. Until you do, a name takes the
theme's colour for its longest leading part that the theme knows: a
`title.scenario` is coloured as a `title`, and `text.step`, which no
built-in theme knows, is in the editor's text colour.

| Name | What it colours |
| --- | --- |
| `title.specification` | the specification heading |
| `title.scenario` | a scenario heading |
| `title.concept` | a concept heading |
| `title` | a heading Gauge ignores: a second specification heading, or a scenario heading before the specification heading; in a concept file, a scenario heading, or a concept heading before the first step of the concept above it. Other languages' headings share this name |
| `title.teardown` | the `___` line before the teardown steps |
| `comment.gauge` | a comment line, and a table Gauge reads as comments or drops |
| `punctuation.list_marker.step` | the `*` of a step |
| `text.step` | the text of a step |
| `string.parameter` | a `"static"` parameter, and a `"""` parameter |
| `constant.parameter` | a `<dynamic>` parameter, also in a table cell or a concept heading |
| `attribute.tags` | a tags line |
| `attribute.external_table` | a `table:` line |
| `constant.table_header` | a cell of a table's header |
| `string.table_cell` | a cell of a table row |
| `punctuation.table_border` | a table's `\|` and its `---` row |

To colour one, add it to the `theme_overrides` setting in Zed's
`settings.json`, under the name of the theme you use as the theme selector
shows it. This makes step text purple in One Dark:

```json
{
  "theme_overrides": {
    "One Dark": {
      "syntax": {
        "text.step": { "color": "#c678dd" }
      }
    }
  }
}
```

A name takes `color`, `background_color`, `font_style` (`"italic"`) and
`font_weight` (such as `700`). Give each theme you switch between, a light
and a dark one for example, an entry of its own.

## Compared with Gauge's IntelliJ plugin

What JetBrains' Gauge plugin for IntelliJ does, this extension does as
Zed allows, or not at all where Zed has nothing to do it with.

Done differently:

- File types: `.spec` and `.cpt` are two languages, with no file icon of
  their own, as Zed takes icons from icon themes.
- Colours: no settings page; each kind of text has a name a theme can
  colour ([Colours](#colours)).
- Tables: the snippets `:table:1` to `:table:6` put a table on the line
  below, with a stop in every cell.
- Headings: the snippets `:spec` and `:sce` insert an underlined heading
  with its text selected.
- New files: no New-file menu entries; the snippets `:specfile` and
  `:cptfile` fill an empty file with Gauge's templates.
- The Gauge executable: `gauge_path` in Zed's settings, otherwise `gauge`
  on `PATH`, with a message when there is none.
- Gauge's version: a message when Gauge is older than 0.9.0.
- A stopped daemon: a message with its output and where to report it,
  without buttons.
- Settings: no settings page; Gauge's path and home are keys in Zed's
  settings ([Where Gauge's tools are found](#where-gauges-tools-are-found)).
- Steps from libraries: read from the class files of the JARs and class
  folders on the build tool's classpath.
- Undefined steps: Gauge's error over the step line, in specifications
  and in the concepts they use.
- Blank steps: Gauge's parse error, which hides the file's other errors
  until it is fixed.
- Files with errors: marked in the project panel by Zed, and on tabs with
  two Zed settings ([Files with errors](#files-with-errors)).
- Going to the implementation: go to definition opens the Kotlin function.
- Completing a step: every step and concept Gauge knows, with values as
  placeholders.
- Completing a value: from the values in the file as last saved, those
  that contain what is typed.
- Completing a parameter name: from the file as last saved.
- Folding: ranges given by the helper, with a Zed setting
  ([Folding](#folding)).
- Run buttons: on the specification heading and each scenario heading; a
  click opens a menu whose first entry runs.
- Running several specifications: tasks for all specifications and for
  the current file's folder, as no task can take what is selected in the
  project panel.
- Run options: no configuration form; tasks with Gauge's command-line
  options, which you copy and change
  ([Running with options](#running-with-options)).
- Running in parallel: a task with `--parallel`.
- Running failures again: the task "Gauge: rerun failed".
- Results: Gauge's output in the terminal, with no tree, durations or
  hook entries, as an extension cannot add a panel.
- Preview: a task builds the page with Spectacle and opens it in the
  browser.
- Installing Spectacle: the task "Gauge: install spectacle", which the
  preview names when Spectacle is missing.
- Finding usages: Zed's find all references, in the files as last saved.
- Turning a value into a parameter: a code action with the caret in the
  value, which leaves the new text unselected.
- Turning a parameter into a value: a code action with the caret in the
  parameter, which leaves the new text unselected.
- Creating a step implementation: quick fixes, one for each Kotlin step
  file (at most ten) and one for a new file.
- Renaming a step: Zed's rename on the step, in place of a dialog.
- Extracting a concept: a code action on steps selected in a
  specification; not in a concept file, where Gauge's extractor fails.
- Debugging: a debug entry for each run task but the parallel run and
  reruns, which attaches Zed's debugger to the JVM.
- `manifest.json`: Gauge's schema is given to Zed's JSON language server
  for Gauge projects, and a problem shows as a warning.

Not carried over:

- Saving on Enter: Zed gives Gauge every edit without saving; a rename or
  an extraction asks you to save first.
- Notification groups: Zed has no settings for groups of messages.
- Notifications during a run: Gauge gives them only in the output that
  feeds IntelliJ's results tree; the terminal shows the same notices as
  text.
- Unused step and hook functions: the warnings come from the Kotlin
  language server, which an extension cannot change.
- Unused keys in `env` property files: Zed has no such check.
- Setting up a project without Maven or Gradle: Zed has no module setup.
- The New Project wizard: Zed has none; run `gauge init` in a terminal.
- The wizard's Maven templates: part of the wizard, and for Java.
- The wizard's Gradle template: part of the wizard, and for Java.

## Known limits

- Java `@Step` methods in a Gauge project are not seen by Gauge's
  language server while this extension's runner is in use: it reads
  Kotlin sources only, so steps implemented in Java are shown as
  undefined. `gauge run` still runs them.
- While an `@Step(` or the quote that opens its text is not closed yet in
  a Kotlin file, the steps of the functions below it in that file are
  shown as undefined until it is closed. Zed closes brackets and quotes
  as you type them, so this is seen when that is turned off or a closing
  one is deleted.
- A Gauge project inside the Gauge project you opened is served by the
  daemon of the one you opened.
- Deleting `manifest.json` while Zed is open leaves the daemon running
  until you close the project.
- Zed (1.30) asks for a file's folding ranges when the file changes, but
  not always when it only opens, so a file you have just opened may show
  no fold arrows until you edit it. Typing a character and deleting it is
  enough.

- In a value or a parameter name that is not closed and runs to the end
  of the line, the list is narrowed by the last word before the caret
  only, so a value or name taken there replaces what was typed before
  that word too. Zed closes a quote or `<` typed at the end of a line, so
  this is seen when the closing one was deleted.
- When the runner that the helper gives Gauge is killed, Gauge does not
  start it again, and steps are no longer found until you run `editor:
  restart language server`.
- Once Zed's message that Gauge stopped has closed, nothing on screen
  says that it is stopped: the underlines it gave stay as they were.

- A build wrapper (`mvnw`, `gradlew`) is used only when it is in the
  Gauge project's folder, beside its `manifest.json`. One in a folder
  above, as in a Gradle build of several projects with the Gauge project
  as one of them, is not: the build tool on `PATH` builds the project and
  gives its classpath. When there is none, a run stops and says that the
  tool could not be run, and the steps of libraries are not known.
- A `<specsDir>` set for Gauge's Maven plugin in the project's `pom.xml`
  takes the place of the run's `-DspecsDir=pom.xml`: a build with
  `gauge:validate` bound to it then checks those specifications and
  stops the run while one of them has an error, also one the run leaves
  out.

- With `allow_multiline_step = true` in a project's
  `env/default/default.properties`, Gauge reads the lines that follow a
  step, up to a blank line, as part of that step, but Zed colours them as
  comments: the grammar that colours a file cannot read the project's
  settings.

## Development

- `extension.toml`, `languages/` and `src/` are the extension, compiled by
  Zed for `wasm32-wasip2`: `cargo build --release --target wasm32-wasip2`.
- `src/lib.rs` has tests of its own: `cargo test`.
- `package/` holds what a prebuilt package (a zip of the built extension
  and the helper for each system) adds: `install.sh`, whose first lines
  say what the package holds, and `INSTALL.md`, the package's install
  instructions.
- `src/manifest-schema.json` is `gauge/resources/schemas/gauge-1.0.json`
  of [intellij-plugins](https://github.com/JetBrains/intellij-plugins)
  (Apache License 2.0), unchanged.
- `helper/` is the helper: `cd helper && cargo test`. It reads Gauge
  files with tree-sitter-gauge, for folding ranges, at the revision
  `helper/Cargo.toml` names; keep it the one `extension.toml` names.
  Gauge's protocol between its daemon and a language runner is generated
  at build time from `helper/proto/`, copied from
  [gauge-proto](https://github.com/getgauge/gauge-proto) (Apache License
  2.0, `helper/proto/LICENSE`), by a protobuf compiler written in Rust:
  no `protoc` is needed.

## License

MIT; see [LICENSE](LICENSE). Two parts are others' work under the Apache
License 2.0: `helper/proto/` is Gauge's, from
[gauge-proto](https://github.com/getgauge/gauge-proto), with its own
[LICENSE](helper/proto/LICENSE), and `src/manifest-schema.json` is
JetBrains' schema from
[intellij-plugins](https://github.com/JetBrains/intellij-plugins).
