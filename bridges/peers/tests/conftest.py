import os
import shutil
from pathlib import Path

import pytest
from scratch_machine import Machine


@pytest.fixture
def machine(tmp_path):
    """Return one scratch machine on the keeper that ESTAFETTE_KEEPER names."""
    keeper = os.environ["ESTAFETTE_KEEPER"]
    found = shutil.which(keeper)
    if found is None:
        pytest.fail(f"no estafette-keeper program stands at {keeper!r}")
    return Machine(tmp_path / "machine", Path(found).resolve())
