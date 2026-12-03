// Author divergent private metadata images from an existing unsigned seed.
// No assembly loading, task/provider execution, source build or source check.
open System
open System.IO
open System.Reflection
open System.Reflection.Metadata
open System.Reflection.Metadata.Ecma335
open System.Reflection.PortableExecutable
open System.Security.Cryptography
open System.Text
open System.Text.Json

let seed = Environment.GetEnvironmentVariable "FSHARP_CONTEXT_SEED" |> Path.GetFullPath
let output = Environment.GetEnvironmentVariable "FSHARP_CONTEXT_OUTPUT" |> Path.GetFullPath
let bytes = File.ReadAllBytes seed
let sha (value:byte array) = Convert.ToHexString(SHA256.HashData value).ToLowerInvariant()
let seedHash = "9ac034b40be791d5eb1f331743bdb20f5bb076fa5b1fe1e5e78a9063153e42a9"
if sha bytes <> seedHash then failwith "Expected the reviewed existing unsigned C.dll fixture"
if Directory.Exists output || File.Exists output then failwith "A fresh private output directory is required"
let stream = new MemoryStream(bytes, false)
let pe = new PEReader(stream)
let reader = pe.GetMetadataReader()
let assembly = reader.GetAssemblyDefinition()
if not assembly.PublicKey.IsNil || (assembly.Flags &&& AssemblyFlags.PublicKey) <> enum 0 then
    failwith "The authored fixture must be unsigned"
if (pe.PEHeaders.CorHeader.Flags &&& CorFlags.StrongNameSigned) <> enum 0 then
    failwith "The authored fixture must have no strong-name signature"
if reader.GetString assembly.Name <> "C" || assembly.Version <> Version(1,0,0,0) then
    failwith "Unexpected seed assembly identity"
let handle = reader.TypeDefinitions |> Seq.filter(fun handle -> reader.GetString(reader.GetTypeDefinition(handle).Name) = "FixtureClass") |> Seq.exactlyOne
let definition = reader.GetTypeDefinition handle
if not definition.Namespace.IsNil then failwith "Unexpected seed namespace"
let metadataStart = pe.PEHeaders.MetadataStartOffset
let stringsStart = metadataStart + reader.GetHeapMetadataOffset HeapIndex.String
let nameOffset = stringsStart + MetadataTokens.GetHeapOffset definition.Name
let stringWidth = if reader.GetHeapSize HeapIndex.String > 65535 then 4 else 2
let namespaceOffset = metadataStart + reader.GetTableMetadataOffset(TableIndex.TypeDef)
                      + (MetadataTokens.GetRowNumber handle - 1) * reader.GetTableRowSize(TableIndex.TypeDef) + 4 + stringWidth
let namespaceIndex = MetadataTokens.GetHeapOffset assembly.Name
let versionOffset = metadataStart + reader.GetTableMetadataOffset(TableIndex.Assembly) + 4
let nameLength = Encoding.UTF8.GetByteCount "FixtureClass"
if reader.GetTableRowCount TableIndex.Assembly <> 1 then failwith "Unexpected Assembly table shape"
Directory.CreateDirectory output |> ignore
let rows = ResizeArray<obj>()
for label,name,major in ["a-v1","FixtureClass",1; "b-v1","DifferentTag",1; "b-v2","DifferentTag",2] do
    let authored = Array.copy bytes
    let replacement = Encoding.UTF8.GetBytes name
    if replacement.Length <> nameLength then failwith "Authored names must preserve the string-heap width"
    replacement.CopyTo(authored,nameOffset)
    let namespaceBytes = if stringWidth=2 then BitConverter.GetBytes(uint16 namespaceIndex) else BitConverter.GetBytes(uint32 namespaceIndex)
    namespaceBytes.CopyTo(authored,namespaceOffset)
    BitConverter.GetBytes(uint16 major).CopyTo(authored,versionOffset)
    let directory = Path.Combine(output,label)
    Directory.CreateDirectory directory |> ignore
    let file = Path.Combine(directory,"C.dll")
    File.WriteAllBytes(file,authored)
    use verifyStream = new MemoryStream(authored,false)
    use verifyPe = new PEReader(verifyStream)
    let verify = verifyPe.GetMetadataReader()
    let actual = verify.GetAssemblyDefinition()
    let types = verify.TypeDefinitions |> Seq.map(fun handle ->
        let typ=verify.GetTypeDefinition handle
        let ns=verify.GetString typ.Namespace
        (if ns="" then "" else ns+".")+verify.GetString typ.Name) |> Seq.toArray
    if actual.Version <> Version(major,0,0,0) || not(Array.contains ("C."+name) types) then
        failwith "Authored metadata did not round-trip"
    rows.Add(box {|path=file;sha256=sha authored;assemblyName=verify.GetString actual.Name;assemblyVersion=actual.Version.ToString();typeNames=types|})
if sha(File.ReadAllBytes seed) <> seedHash then failwith "Seed changed"
let report = {|kind="authored-divergent-project-metadata-images";passed=true;seed=seed;seedSha256=seedHash;
              runtime=Environment.Version.ToString();metadataReader=typeof<MetadataReader>.Assembly.Location;
              offsets={|name=nameOffset;namespaceIndex=namespaceOffset;assemblyMajor=versionOffset;stringWidth=stringWidth|};
              variants=rows;note="Private metadata edits only; no source build/check or runtime assembly load"|}
File.WriteAllText(Path.Combine(output,"report.json"),JsonSerializer.Serialize(report,JsonSerializerOptions(WriteIndented=true))+"\n")
pe.Dispose()
stream.Dispose()
printfn "%s" (JsonSerializer.Serialize {|passed=true;variants=rows.Count;output=output|})
