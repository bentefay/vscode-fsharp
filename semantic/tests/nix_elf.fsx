// Test the actual producer ELF reader, including glibc's empty-path distinction.
// Reflection avoids adding a production RPC merely for a private parser test.
open System
open System.IO
open System.Reflection

let args=Environment.GetCommandLineArgs()
let assembly=Assembly.LoadFrom(args[args.Length-1])
let moduleType=assembly.GetType("FSharpNavigator.Semantic.GlobalizationProfile",true)
let reader=moduleType.GetMethod("elfSearchPaths",BindingFlags.NonPublic ||| BindingFlags.Static)
if isNull reader then failwith "Missing producer ELF reader"
let temporary=Path.Combine(Path.GetTempPath(),"fsnav-elf-"+Guid.NewGuid().ToString("N"))
Directory.CreateDirectory temporary |> ignore
let elf (path:string) (value:string) =
    let bytes=Array.zeroCreate<byte> (240+Text.Encoding.UTF8.GetByteCount(value)+1)
    let put at (value:byte array)=Array.Copy(value,0,bytes,at,value.Length)
    put 0 [|0x7fuy;byte 'E';byte 'L';byte 'F';2uy;1uy|]
    put 18 (BitConverter.GetBytes(62us))
    put 32 (BitConverter.GetBytes(64UL))
    put 54 (BitConverter.GetBytes(56us))
    put 56 (BitConverter.GetBytes(2us))
    put 64 (BitConverter.GetBytes(1u))
    put 96 (BitConverter.GetBytes(uint64 bytes.Length))
    put 120 (BitConverter.GetBytes(2u))
    put 128 (BitConverter.GetBytes(176UL))
    put 152 (BitConverter.GetBytes(64UL))
    for offset,tag,value in [176,5L,240UL;192,10L,uint64(bytes.Length-240);208,29L,0UL] do
        put offset (BitConverter.GetBytes(tag))
        put (offset+8) (BitConverter.GetBytes(value))
    put 240 (Text.Encoding.UTF8.GetBytes(value))
    File.WriteAllBytes(path,bytes)
let invoke allowEmpty path = reader.Invoke(null,[|box allowEmpty;box path|]) :?> string array
try
    for value,accepted in ["",true;"/absolute",true;"/absolute:",false;":/absolute",false;"/absolute::/other",false;"relative",false;"$UNKNOWN",false] do
        let path=Path.Combine(temporary,"input")
        elf path value
        let result=try invoke true path |> ignore;true with :? TargetInvocationException -> false
        if result<>accepted then failwithf "ELF path %A: accepted=%b" value result
    let path=Path.Combine(temporary,"input")
    elf path ""
    let legacyRejected=try invoke false path |> ignore;false with :? TargetInvocationException -> true
    if not legacyRejected then failwith "Legacy empty-path behavior changed"
    printfn "PASS 8 actual producer ELF search-path controls"
finally
    Directory.Delete(temporary,true)
