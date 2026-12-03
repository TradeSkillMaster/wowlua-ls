**Bug Fixes**
- In a workspace with several addons (`addonRoot`), one addon's type for a namespace field no longer carries over to another addon's field with the same name. Each addon now sees its own field, and false `type-mismatch` warnings on the other addon's writes are gone.
