# Messages shared by the overlay and the modules, so a consumer reads the same text everywhere.
{
  # A package is missing for the consumer's platform (one outside the flake's `systems`).
  noPackage = name: system: "xmpp-agent-tools has no package ${name} for ${system}";
}
