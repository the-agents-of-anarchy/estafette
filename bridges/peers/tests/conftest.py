import os
import shutil
from pathlib import Path

import pytest
from scratch_machine import Machine


@pytest.fixture
def machine(tmp_path):
    program = os.environ["ESTAFETTE_PROGRAM"]
    found = shutil.which(program)
    if found is None:
        pytest.fail(f"no estafette program stands at {program!r}")
    return Machine(tmp_path / "machine", Path(found).resolve())
