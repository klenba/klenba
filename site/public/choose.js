// Choosing another username after the first one was taken during payment (D15). Used by
// welcome.html, which is handed the token by the billing Worker, and choose-name.html, which
// reads it from the link in the email. `done` gets the Worker's answer when an account is
// made: with the invite code on the first call, and without it when it was shown before.
function setUpChoose(token, done) {
  var BILLING = "https://pay.klenba.app";
  var input = document.getElementById("choose-username");
  var button = document.getElementById("choose-go");
  var note = document.getElementById("choose-status");

  function say(text, kind) {
    note.textContent = text;
    note.className = "status" + (kind ? " " + kind : "");
  }

  var WORDS = {
    taken: "That username is taken too. Try another.",
    invalid: "A username can use lowercase letters, digits, dots, dashes and underscores.",
    already_chosen: "A username was already chosen for this payment. Check your email for the invite code, or write to support@klenba.app.",
    not_paid: "This subscription is no longer active, so no account can be made. Write to support@klenba.app.",
    unknown: "This link is not valid. Use the link in the email we sent you, or write to support@klenba.app."
  };

  function choose() {
    var name = input.value.trim();
    if (!name) { say("Type the username you want.", "bad"); return; }
    button.disabled = true;
    say("Choosing…");
    fetch(BILLING + "/v1/choose-name", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token: token, username: name })
    }).then(function (response) {
      return response.json().then(function (body) { return body; }, function () { return {}; });
    }).then(function (body) {
      if (body.status === "provisioned") {
        say("");
        done(body);
        return;
      }
      say(WORDS[body.status] || "Something went wrong. Try again in a moment.", "bad");
      button.disabled = false;
    }).catch(function () {
      say("Something went wrong. Try again in a moment.", "bad");
      button.disabled = false;
    });
  }

  button.addEventListener("click", choose);
  input.addEventListener("keydown", function (event) {
    if (event.key === "Enter") { event.preventDefault(); choose(); }
  });
}
