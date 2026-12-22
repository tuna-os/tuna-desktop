"""Drive an isolated Tuna Desktop session, as Playwright drives a browser.

docs/agent-testing.md is the guide; scripts/tuna-agent is the command.
"""
from .desktop import Desktop, Locator
from .errors import AgentError
from .session import Session

__all__ = ["AgentError", "Desktop", "Locator", "Session"]
