from pathlib import Path
import hashlib,sys,tarfile
archive,dest=map(Path,sys.argv[1:])
assert hashlib.sha256(archive.read_bytes()).hexdigest()=='69026e2e8af55a4d2f20c0c17f690e8b31472bf76ab75b1205d3a0fab60c8f84'
with tarfile.open(archive,mode='r:gz') as package:
    member=package.getmember('v8-0.91.1/third_party/icu/flutter_desktop/icudtl.dat')
    assert member.isfile() and member.size==1690816
    data=package.extractfile(member).read()
assert hashlib.sha256(data).hexdigest()=='ec19b397fc9eba946ba39a50073196d0e61a1251586e14dd8d5d00508e0d1f14'
with dest.open('xb') as f: f.write(data)
