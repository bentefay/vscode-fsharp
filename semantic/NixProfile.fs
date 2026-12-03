namespace FSharpNavigator.Semantic

open System
open System.IO
open System.Text.Json
open System.Diagnostics
open System.Globalization
open System.Runtime.InteropServices

/// A single concrete Nix closure, never a version-only acceptance rule.
/// The independently embedded native policy checks these witnesses again.
module NixProfile =
    let manifest =
        use stream=typeof<ProjectModel>.Assembly.GetManifestResourceStream("FSharpNavigator.Semantic.NixSdk404Profile.json")
        if isNull stream then failwith "Missing embedded Nix profile"
        use document=JsonDocument.Parse stream
        document.RootElement.Clone()
    let text name = Json.str name "" manifest
    let files = Json.array "files" manifest |> Array.map(fun row -> {path=Json.str "path" "" row;sha256=Json.str "sha256" "" row})
    let selected (sdkRoot:string) = Paths.canonical(sdkRoot.TrimEnd(Path.DirectorySeparatorChar))=text "sdkRoot"
    let verify (captured:FileStamp array) =
        for expected in files do
            if not(captured |> Array.exists(fun actual -> actual=expected)) then
                failwith $"Nix profile implementation or locale bytes differ: {expected.path}"

    let requireRuntimeImplementations (loaded:Set<string>) =
        let required=["libcoreclr.so";"libhostfxr.so";"libhostpolicy.so";"System.Private.CoreLib.dll";"libc.so.6";"ld-linux-x86-64.so.2";"libicuuc.so.78.3";"libicui18n.so.78.3";"libicudata.so.78.3"]
        for file in files |> Array.filter(fun file -> required |> List.contains(Path.GetFileName file.path)) do
            if not(loaded.Contains file.path) then failwith $"Nix runtime implementation was not loaded: {file.path}"
        for prefix in ["libicuuc.so";"libicui18n.so";"libicudata.so"] do
            if loaded |> Seq.filter(fun file -> (Path.GetFileName file).StartsWith(prefix,StringComparison.Ordinal)) |> Seq.length <> 1 then
                failwith $"Nix runtime has an unqualified ICU selection: {prefix}"

    let metadataRuntime (selectors:string array) =
        let installation=Path.GetDirectoryName(Path.GetDirectoryName(text "sdkRoot"))
        if Environment.ProcessPath<>Path.Combine(installation,"dotnet") || RuntimeEnvironment.GetRuntimeDirectory().TrimEnd(Path.DirectorySeparatorChar)<>Path.Combine(installation,"shared/Microsoft.NETCore.App",text "runtimeVersion") then
            failwith "Metadata runtime does not select the qualified Nix installation"
        if Environment.GetEnvironmentVariable("LOCALE_ARCHIVE")<>text "localeArchive" then
            failwith "Metadata runtime requires the pinned Nix locale archive"
        if File.Exists(text "loaderCache") || Directory.Exists(text "loaderCache") then
            failwith "Metadata runtime requires the pinned loader cache to remain absent"
        for entry in Environment.GetEnvironmentVariables() |> Seq.cast<System.Collections.DictionaryEntry> do
            let key=string entry.Key
            if selectors |> Array.exists(fun name -> String.Equals(name,key,StringComparison.OrdinalIgnoreCase) && name<>key) then
                failwith $"Noncanonical metadata startup selector: {key}"
        for name in selectors do
            let value=Environment.GetEnvironmentVariable name
            if not(String.IsNullOrEmpty value) && not(name="LOCALE_ARCHIVE" && value=text "localeArchive") then
                failwith $"Unsupported metadata startup selector: {name}"
        // Initialize ICU before inspecting actual loaded implementations.
        CultureInfo.CurrentCulture.CompareInfo.Version |> ignore
        use process=Process.GetCurrentProcess()
        let mappings=File.ReadLines("/proc/self/maps") |> Seq.choose(fun line ->
            let parts=line.Split((null:char array),6,StringSplitOptions.RemoveEmptyEntries)
            if parts.Length=6 && parts[5].StartsWith('/') then Some parts[5] else None)
        let loaded=Seq.append (process.Modules |> Seq.cast<ProcessModule> |> Seq.map(fun m -> m.FileName)) mappings |> Set.ofSeq |> Set.add typeof<obj>.Assembly.Location
        requireRuntimeImplementations loaded
        let captured=files |> Array.map(fun file -> Fingerprints.file file.path)
        verify captured
        captured
