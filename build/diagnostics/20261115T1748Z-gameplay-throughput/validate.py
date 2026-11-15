from pathlib import Path
import json,os,subprocess,sys,time
root=Path("/tmp/zelda-throughput-um4f7tvj")
label=sys.argv[1]
source=root/("baseline" if label=="baseline" else "src")
command=["cargo","build","--release","--locked","--offline"]
if label=="baseline":
 command += ["-p","lifter","--features","native","--bin","native-object","--jobs","2"]
else:
 command += ["-p","host","--bin","host","--bin","prepare-shaders","-p","lifter","--features","lifter/native","--bin","native-object","--bin","native-leaf-inventory","--jobs","2"]
scope=["systemd-run","--user","--scope","--quiet","--slice=zelda_cpu.slice","-p","CPUQuota=200%","-p","MemoryHigh=6G","-p","MemoryMax=8G","-p","MemorySwapMax=0","--"]
env=dict(os.environ,CARGO_HOME=str(root/"cargo-home"),CARGO_TARGET_DIR=str(root/"target"))
start=time.monotonic()
with (root/(label+".log")).open("w") as out:
 proc=subprocess.run(scope+command,cwd=source,env=env,stdout=out,stderr=subprocess.STDOUT)
log=(root/(label+".log")).read_text()
result={"label":label,"canonical_base":"d9bd122e44dda59eee7d7c1830775516765c94c9","source":subprocess.check_output(["git","rev-parse","HEAD"],cwd=source,text=True).strip(),"command":command,"scope":scope,"exit_code":proc.returncode,"seconds":round(time.monotonic()-start,3),"warnings":[l for l in log.splitlines() if "warning:" in l]}
(root/(label+"-result.json")).write_text(json.dumps(result,indent=2)+"\n")
print(json.dumps(result))
sys.exit(proc.returncode)
